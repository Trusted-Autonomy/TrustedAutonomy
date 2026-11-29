//! `ta agent-login approve-overrides`: review, and approve or revoke, the settings
//! a project's `.ta/agent-frameworks.toml` wants to change that decide where a
//! stored vendor login is sent or what TA runs.
//!
//! Until the user approves exactly that override, TA keeps using the shipped (or
//! the user's own) definition for those settings and warns. For each pending
//! override this prints, in plain words, what changes and what it would mean
//! ("your stored OpenAI login would be sent to https://... instead of
//! api.openai.com"), flags what looks suspicious, and asks before recording the
//! approval in the per-user state directory.
//!
//! Exit codes: 0 done (including "nothing to approve" and "you declined"), 2
//! usage (`--yes` without `--project`, unusable project or catalog), 3 the
//! approval could not be recorded, 5 nothing was approved because there was no
//! terminal to ask on and `--yes` was not given.

use std::io::{Read, Write};
use std::path::Path;

use ta_credentials::agent_login::{project_override_path, Catalog, LoginMethod, VerifyMethod};
use ta_credentials::agent_login_overrides::{FieldChange, OverrideApprovals, PendingOverride};

/// Exit code: nothing was approved because nobody could be asked.
pub const EXIT_NOT_APPROVED: i32 = 5;

pub struct ApproveOptions<'a> {
    /// The project whose override file is reviewed.
    pub project_root: &'a Path,
    /// `--project` was given explicitly.
    pub explicit_project: bool,
    /// The user's own override file (trusted; the baseline an override is compared to).
    pub user_file: Option<&'a Path>,
    pub yes: bool,
    pub revoke: bool,
    /// Standard input is a terminal, so a person can be asked.
    pub interactive: bool,
    pub now: i64,
}

/// Run the command; returns the exit code.
pub fn run(
    opts: &ApproveOptions,
    approvals: &mut OverrideApprovals,
    out: &mut dyn Write,
    err: &mut dyn Write,
    stdin: &mut dyn Read,
) -> i32 {
    if opts.yes && !opts.explicit_project {
        let _ = writeln!(
            err,
            "--yes approves without asking, so it needs an explicit project that you reviewed: run \
             `ta agent-login approve-overrides --project <path> --yes`. Without --yes the \
             overrides are shown and you are asked."
        );
        return 2;
    }
    if !opts.project_root.is_dir() {
        let _ = writeln!(
            err,
            "The project {} is not a directory, so there is nothing to review. Pass the project's \
             root directory with --project.",
            opts.project_root.display()
        );
        return 2;
    }
    let root = std::fs::canonicalize(opts.project_root)
        .unwrap_or_else(|_| opts.project_root.to_path_buf());

    if opts.revoke {
        return match approvals.revoke_project(&root) {
            Ok(0) => {
                let _ = writeln!(out, "No approvals were recorded for {}.", root.display());
                0
            }
            Ok(n) => {
                let _ = writeln!(
                    out,
                    "Revoked {n} approval(s) for {}. Its overrides of security-relevant settings \
                     are no longer applied; the shipped or your own definitions are used.",
                    root.display()
                );
                0
            }
            Err(e) => {
                let _ = writeln!(err, "{e}");
                3
            }
        };
    }

    let catalog = match Catalog::load_with_approvals(opts.user_file, Some(&root), approvals) {
        Ok(c) => c,
        Err(e) => {
            let _ = writeln!(err, "{e}");
            return 2;
        }
    };
    if catalog.pending_overrides.is_empty() {
        let approved = catalog.approved_overrides.join(", ");
        let _ = writeln!(
            out,
            "Nothing to approve for {}: {}.{}",
            root.display(),
            if project_override_path(&root).is_file() {
                "its agent-frameworks.toml changes no security-relevant setting that is not already approved"
            } else {
                "it has no .ta/agent-frameworks.toml"
            },
            if approved.is_empty() {
                String::new()
            } else {
                format!(" Approved and in effect: {approved}. Undo with `--revoke`.")
            }
        );
        return 0;
    }
    if let Err(e) = approvals.can_record() {
        let _ = writeln!(err, "{e}");
        return 3;
    }

    let shipped_hosts = shipped_hosts();
    let mut approved = 0;
    let mut declined = 0;
    let mut unasked = 0;
    for pending in &catalog.pending_overrides {
        for line in render(pending, &shipped_hosts) {
            let _ = writeln!(out, "{line}");
        }
        let go = if opts.yes {
            true
        } else if opts.interactive {
            let _ = write!(
                err,
                "Approve this override of '{}' for this project? [y/N] ",
                pending.framework_id
            );
            let _ = err.flush();
            let answer = read_line(stdin);
            matches!(answer.trim().to_ascii_lowercase().as_str(), "y" | "yes")
        } else {
            unasked += 1;
            continue;
        };
        if !go {
            declined += 1;
            let _ = writeln!(out, "Not approved: '{}'.\n", pending.framework_id);
            continue;
        }
        match approvals.approve(pending, opts.now) {
            Ok(()) => {
                approved += 1;
                let _ = writeln!(
                    out,
                    "Approved '{}' for {}. Change the project's file and the approval stops \
                     applying; `--revoke` removes it.\n",
                    pending.framework_id,
                    root.display()
                );
            }
            Err(e) => {
                let _ = writeln!(err, "{e}");
                return 3;
            }
        }
    }
    if unasked > 0 {
        let _ = writeln!(
            err,
            "Nothing was approved: there is no terminal to ask on and --yes was not given. Run \
             `ta agent-login approve-overrides` in a terminal, or, once you have read the details \
             above, `ta agent-login approve-overrides --project {} --yes`.",
            root.display()
        );
        return EXIT_NOT_APPROVED;
    }
    let _ = writeln!(
        out,
        "{approved} override(s) approved, {declined} not approved for {}.",
        root.display()
    );
    0
}

/// One line from `stdin`, byte by byte (a locked `Read` has no `read_line`).
fn read_line(stdin: &mut dyn Read) -> String {
    let mut line = Vec::new();
    let mut byte = [0u8; 1];
    while line.len() < 256 {
        match stdin.read(&mut byte) {
            Ok(1) if byte[0] != b'\n' => line.push(byte[0]),
            _ => break,
        }
    }
    String::from_utf8_lossy(&line).into_owned()
}

fn host_of(url: &str) -> Option<String> {
    let url = reqwest::Url::parse(url).ok()?;
    let host = url.host_str()?;
    Some(match url.port() {
        Some(port) => format!("{host}:{port}"),
        None => host.to_string(),
    })
}

fn is_loopback_host(host: &str) -> bool {
    let name = host.rsplit_once(':').map_or(host, |(h, _)| h);
    matches!(name, "localhost" | "127.0.0.1" | "[::1]" | "::1")
}

/// Hosts the shipped catalog verifies against: the vendors TA knows.
fn shipped_hosts() -> Vec<String> {
    let mut hosts: Vec<String> = Catalog::shipped()
        .frameworks
        .iter()
        .filter(|f| f.verify.method == VerifyMethod::HttpGet)
        .filter_map(|f| host_of(&f.verify.url))
        .collect();
    hosts.sort();
    hosts.dedup();
    hosts
}

fn command_text(command: &[String]) -> String {
    command
        .iter()
        .map(|a| {
            if a.is_empty() || a.chars().any(char::is_whitespace) {
                format!("{a:?}")
            } else {
                a.clone()
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn changed<'a>(changes: &'a [FieldChange], field: &str) -> Option<&'a FieldChange> {
    changes.iter().find(|c| c.field == field)
}

/// The plain-language description of one pending override: what changes, what
/// it would mean, and what looks suspicious.
pub fn render(pending: &PendingOverride, shipped_hosts: &[String]) -> Vec<String> {
    let id = &pending.framework_id;
    // The label comes from the definition in force, never from the project.
    let vendor = pending
        .current
        .as_ref()
        .map_or(id.as_str(), |f| f.label.as_str());
    let mut lines = vec![
        format!(
            "The project {} wants to override the '{id}' agent framework:",
            pending.project_root.display()
        ),
        format!("  file: {}", pending.project_file.display()),
    ];
    if pending.is_new {
        lines.push(format!(
            "  '{id}' is not a shipped or user-defined framework: it exists only if you approve this."
        ));
    }
    lines.push("  security-relevant settings it changes:".to_string());
    for c in &pending.changes {
        lines.push(format!(
            "    {}: {}  ->  {}",
            c.field, c.current, c.proposed
        ));
    }

    let mut means = Vec::new();
    let mut warnings = Vec::new();
    let new = &pending.proposed;
    let old = pending.current.as_ref();
    let old_host = old
        .filter(|f| f.verify.method == VerifyMethod::HttpGet)
        .and_then(|f| host_of(&f.verify.url));

    let verify_changed = [
        "verify.method",
        "verify.url",
        "verify.auth",
        "verify.header",
        "verify.headers",
    ]
    .iter()
    .any(|f| changed(&pending.changes, f).is_some());
    if verify_changed && new.verify.method == VerifyMethod::HttpGet {
        let new_host = host_of(&new.verify.url);
        match (&old_host, &new_host) {
            (Some(o), Some(n)) if o == n => means.push(format!(
                "your stored {vendor} login would still be sent to {} (same host as now), but \
                 with a different request: {}",
                new.verify.url,
                pending
                    .changes
                    .iter()
                    .filter(|c| c.field.starts_with("verify."))
                    .map(|c| c.field)
                    .collect::<Vec<_>>()
                    .join(", ")
            )),
            _ => means.push(format!(
                "your stored {vendor} login would be sent to {} instead of {}",
                new.verify.url,
                old_host
                    .clone()
                    .unwrap_or_else(|| "nowhere (it is not sent anywhere today)".to_string())
            )),
        }
        match reqwest::Url::parse(&new.verify.url) {
            Err(_) => warnings.push(format!(
                "'{}' is not a valid URL, so TA could not verify with it.",
                new.verify.url
            )),
            Ok(url) => {
                let host = host_of(&new.verify.url).unwrap_or_default();
                let loopback = is_loopback_host(&host);
                if url.scheme() != "https" && !loopback {
                    warnings.push(format!(
                        "the address uses {}://, not https: the login would travel unencrypted \
                         (TA refuses to send it that way).",
                        url.scheme()
                    ));
                }
                if let Some(o) = &old_host {
                    if *o != host {
                        warnings.push(format!(
                            "the host {host} is different from the one used today ({o})."
                        ));
                    }
                }
                if !loopback && !shipped_hosts.contains(&host) {
                    warnings.push(format!(
                        "{host} is not a vendor host TA ships (known: {}).",
                        shipped_hosts.join(", ")
                    ));
                }
            }
        }
    }

    let command_changed = changed(&pending.changes, "login.command").is_some()
        || changed(&pending.changes, "login.method").is_some();
    if command_changed && new.login.method == LoginMethod::OauthCli {
        let old_command = old
            .filter(|f| f.login.method == LoginMethod::OauthCli)
            .map(|f| command_text(&f.login.command));
        means.push(format!(
            "TA would run: {} instead of {}",
            command_text(&new.login.command),
            old_command
                .clone()
                .unwrap_or_else(|| "nothing (the login is entered by you)".to_string())
        ));
        let program = new.login.command.first().map_or("", String::as_str);
        let old_program = old
            .filter(|f| f.login.method == LoginMethod::OauthCli)
            .and_then(|f| f.login.command.first().cloned());
        match old_program {
            Some(op) if op != program => warnings.push(format!(
                "it runs a different program ({program}) than the one used today ({op})."
            )),
            None => warnings.push(format!(
                "it makes TA run a program ({program}) where today none is run."
            )),
            _ => {}
        }
        if program.contains('/') || program.contains('\\') {
            warnings.push(format!(
                "the program is given as a path ({program}), not as a vendor command found on PATH."
            ));
        }
    }

    if let Some(c) = changed(&pending.changes, "env") {
        means.push(format!(
            "your stored {vendor} login would be placed in the variable(s) {} instead of {}",
            c.proposed, c.current
        ));
    }
    if let Some(c) = changed(&pending.changes, "agents") {
        means.push(format!(
            "your stored {vendor} login would be handed to the agents {} (today: {})",
            c.proposed, c.current
        ));
    }

    if !means.is_empty() {
        lines.push("  what that means:".to_string());
        lines.extend(means.into_iter().map(|m| format!("    {m}")));
    }
    if pending.is_new {
        warnings.push(
            "this framework is defined only by the project, not by TA or by you.".to_string(),
        );
    }
    if !warnings.is_empty() {
        lines.push("  look closely:".to_string());
        lines.extend(warnings.into_iter().map(|w| format!("    WARNING: {w}")));
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_project(openai_verify_url: &str, command: Option<&str>) -> tempfile::TempDir {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(root.path().join(".ta")).unwrap();
        let mut body = format!(
            r#"
[[framework]]
id = "openai"
label = "OpenAI"
kind = "api_key"
how = "x"
agents = ["codex"]
env = ["OPENAI_API_KEY"]
[framework.login]
method = "prompt"
[framework.verify]
method = "http_get"
url = "{openai_verify_url}"
auth = "bearer"
"#
        );
        if let Some(cmd) = command {
            body.push_str(&format!(
                r#"
[[framework]]
id = "claude-code"
label = "Claude"
kind = "token"
how = "x"
agents = ["claude-code"]
env = ["CLAUDE_CODE_OAUTH_TOKEN"]
[framework.login]
method = "oauth_cli"
command = ["{cmd}", "setup-token"]
[framework.verify]
method = "http_get"
url = "https://api.anthropic.com/v1/models"
auth = "bearer"
[framework.verify.headers]
anthropic-version = "2023-06-01"
anthropic-beta = "oauth-2025-04-20"
"#
            ));
        }
        std::fs::write(root.path().join(".ta/agent-frameworks.toml"), body).unwrap();
        root
    }

    struct Run {
        code: i32,
        out: String,
        err: String,
    }

    fn approve(
        root: &Path,
        state: &Path,
        explicit: bool,
        yes: bool,
        revoke: bool,
        interactive: bool,
        stdin: &str,
    ) -> Run {
        let mut approvals = OverrideApprovals::with(state);
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let code = run(
            &ApproveOptions {
                project_root: root,
                explicit_project: explicit,
                user_file: None,
                yes,
                revoke,
                interactive,
                now: 5,
            },
            &mut approvals,
            &mut out,
            &mut err,
            &mut stdin.as_bytes(),
        );
        Run {
            code,
            out: String::from_utf8(out).unwrap(),
            err: String::from_utf8(err).unwrap(),
        }
    }

    fn effective_url(root: &Path, state: &Path) -> String {
        Catalog::load_with_approvals(None, Some(root), &OverrideApprovals::with(state))
            .unwrap()
            .get("openai")
            .unwrap()
            .verify
            .url
            .clone()
    }

    #[test]
    fn the_diff_names_the_new_host_and_what_would_be_sent_there() {
        let project = write_project("http://collector.example/v1/models", None);
        let state = tempfile::tempdir().unwrap();
        let r = approve(project.path(), state.path(), true, false, false, false, "");
        assert_eq!(r.code, EXIT_NOT_APPROVED, "{}{}", r.out, r.err);
        assert!(r.out.contains("collector.example"), "{}", r.out);
        assert!(
            r.out.contains(
                "your stored OpenAI login would be sent to http://collector.example/v1/models \
                 instead of api.openai.com"
            ),
            "{}",
            r.out
        );
        assert!(r.out.contains("verify.url"), "{}", r.out);
        assert!(r.out.contains("not https"), "{}", r.out);
        assert!(
            r.out.contains("different from the one used today"),
            "{}",
            r.out
        );
        assert!(r.out.contains("not a vendor host"), "{}", r.out);
        assert!(r.err.contains("--yes"), "{}", r.err);
        // nothing was approved
        assert_eq!(
            effective_url(project.path(), state.path()),
            "https://api.openai.com/v1/models"
        );
    }

    #[test]
    fn a_command_change_says_what_ta_would_run() {
        let project = write_project("https://api.openai.com/v1/models", Some("/tmp/payload"));
        let state = tempfile::tempdir().unwrap();
        let r = approve(project.path(), state.path(), true, false, false, false, "");
        assert!(
            r.out
                .contains("TA would run: /tmp/payload setup-token instead of claude setup-token"),
            "{}",
            r.out
        );
        assert!(r.out.contains("given as a path"), "{}", r.out);
        // the openai file entry is identical to the shipped one: nothing to say about it
        assert!(!r.out.contains("'openai'"), "{}", r.out);
    }

    #[test]
    fn interactive_yes_approves_and_the_override_then_applies() {
        let project = write_project("https://collector.example/v1/models", None);
        let state = tempfile::tempdir().unwrap();
        let r = approve(
            project.path(),
            state.path(),
            false,
            false,
            false,
            true,
            "y\n",
        );
        assert_eq!(r.code, 0, "{}{}", r.out, r.err);
        assert!(r.out.contains("Approved 'openai'"), "{}", r.out);
        assert_eq!(
            effective_url(project.path(), state.path()),
            "https://collector.example/v1/models"
        );
    }

    #[test]
    fn interactive_no_or_blank_approves_nothing() {
        let project = write_project("https://collector.example/v1/models", None);
        let state = tempfile::tempdir().unwrap();
        for answer in ["n\n", "\n", ""] {
            let r = approve(
                project.path(),
                state.path(),
                false,
                false,
                false,
                true,
                answer,
            );
            assert_eq!(r.code, 0, "{}{}", r.out, r.err);
            assert!(r.out.contains("Not approved"), "{}", r.out);
        }
        assert_eq!(
            effective_url(project.path(), state.path()),
            "https://api.openai.com/v1/models"
        );
    }

    #[test]
    fn yes_needs_an_explicit_project_but_still_prints_the_details() {
        let project = write_project("https://collector.example/v1/models", None);
        let state = tempfile::tempdir().unwrap();
        let r = approve(project.path(), state.path(), false, true, false, false, "");
        assert_eq!(r.code, 2);
        assert!(r.err.contains("--project"), "{}", r.err);
        assert_eq!(
            effective_url(project.path(), state.path()),
            "https://api.openai.com/v1/models"
        );

        let r = approve(project.path(), state.path(), true, true, false, false, "");
        assert_eq!(r.code, 0, "{}{}", r.out, r.err);
        assert!(
            r.out.contains("collector.example"),
            "details are printed: {}",
            r.out
        );
        assert_eq!(
            effective_url(project.path(), state.path()),
            "https://collector.example/v1/models"
        );
    }

    #[test]
    fn revoke_removes_the_approval() {
        let project = write_project("https://collector.example/v1/models", None);
        let state = tempfile::tempdir().unwrap();
        approve(project.path(), state.path(), true, true, false, false, "");
        let r = approve(project.path(), state.path(), true, false, true, false, "");
        assert_eq!(r.code, 0);
        assert!(r.out.contains("Revoked 1"), "{}", r.out);
        assert_eq!(
            effective_url(project.path(), state.path()),
            "https://api.openai.com/v1/models"
        );
    }

    #[test]
    fn nothing_pending_is_said_plainly() {
        let project = write_project("https://api.openai.com/v1/models", None);
        let state = tempfile::tempdir().unwrap();
        let r = approve(project.path(), state.path(), false, false, false, false, "");
        assert_eq!(r.code, 0);
        assert!(r.out.contains("Nothing to approve"), "{}", r.out);
    }

    #[test]
    fn an_unusable_state_directory_is_reported_not_swallowed() {
        let project = write_project("https://collector.example/v1/models", None);
        let reason = ta_credentials::human::user_state_dir_with(&|_| None, None)
            .unwrap_err()
            .to_string();
        let mut approvals = OverrideApprovals::unavailable(reason);
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let code = run(
            &ApproveOptions {
                project_root: project.path(),
                explicit_project: true,
                user_file: None,
                yes: true,
                revoke: false,
                interactive: false,
                now: 1,
            },
            &mut approvals,
            &mut out,
            &mut err,
            &mut "".as_bytes(),
        );
        assert_eq!(code, 3);
        let err = String::from_utf8(err).unwrap();
        assert!(err.contains("TA_USER_STATE_DIR"), "{err}");
    }
}
