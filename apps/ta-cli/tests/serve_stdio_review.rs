// serve_stdio_review.rs — Black-box proof, with the real `ta` binary, of what
// `ta serve` over stdio does with a submitted draft.
//
// The harness is a small scripted MCP client: it starts `ta serve` against a
// throwaway project, speaks JSON-RPC over the child's stdin/stdout exactly as an
// agent's MCP client does, and drives one goal end to end (start a goal, write a
// staged file, build a draft, submit it).
//
// What these tests pin:
//   * A draft that is not auto-approved is answered at once with a
//     "pending human review" state that names how to approve it. The server never
//     waits for a decision on the MCP connection (it used to read its own stdin,
//     which IS the MCP transport, and hang).
//   * Nothing but JSON-RPC ever appears on the server's stdout, and nothing a
//     client writes to the server's stdin can approve a draft.
//   * The auto-approve path runs the policy's test command inside the OS
//     verification sandbox and approves or declines on its result.
//   * The MCP surface has no approve/apply, and `ta draft approve` still refuses
//     an agent that has no human credential (CR-02).
//
// Hermetic: HOME, the XDG dirs and TA_USER_STATE_DIR point at throwaway
// directories, TA_NO_KEYCHAIN=1 keeps the real Keychain out, and no agent
// (`claude`, `codex`, ...) is ever started: TA_TEST_NO_EXTERNAL_AGENTS=1 makes
// `ta_goal_start` create the goal without launching one.

#![cfg(unix)]

use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::time::Duration;

use serde_json::{json, Value};
use tempfile::TempDir;

/// How long the harness waits for the server to say anything before it calls the
/// request hung. Every call here is answered in about a second (the sandboxed
/// verification commands take a few); 30s is a backstop for a loaded CI host and
/// exists only so a regression fails the test instead of hanging it. There is no
/// progress signal to wait on instead: a server blocked on a read writes nothing.
const READ_DEADLINE: Duration = Duration::from_secs(30);

/// A throwaway project plus the scratch area (HOME, state dir, server log).
struct Fixture {
    _dir: TempDir,
    project: PathBuf,
    scratch: PathBuf,
}

impl Fixture {
    /// A project with one source file; `policy` is written to `.ta/policy.yaml`
    /// when given.
    fn new(policy: Option<ta_policy::PolicyDocument>) -> Self {
        let dir = TempDir::new().unwrap();
        let project = dir.path().join("project");
        let scratch = dir.path().join("scratch");
        std::fs::create_dir_all(project.join(".ta")).unwrap();
        std::fs::create_dir_all(&scratch).unwrap();
        std::fs::write(project.join("README.md"), "demo\n").unwrap();
        if let Some(doc) = policy {
            std::fs::write(
                project.join(".ta/policy.yaml"),
                serde_yaml::to_string(&doc).unwrap(),
            )
            .unwrap();
        }
        Fixture {
            _dir: dir,
            project,
            scratch,
        }
    }

    /// The environment every `ta` child of this fixture runs in.
    fn command(&self) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_ta"));
        cmd.arg("--project-root")
            .arg(&self.project)
            .arg("--no-version-check")
            .current_dir(&self.project)
            .env_remove("TA_PROJECT_ROOT")
            .env_remove("TA_CHAT_MODE")
            .env_remove("TA_CALLER_MODE")
            .env_remove("TA_GOAL_ORIGIN")
            .env_remove("TA_IS_STAGING")
            .env_remove("CLAUDECODE")
            .env("HOME", self.scratch.join("home"))
            .env("XDG_STATE_HOME", self.scratch.join("xdg-state"))
            .env("XDG_CONFIG_HOME", self.scratch.join("xdg-config"))
            .env("TA_USER_STATE_DIR", self.scratch.join("user-state"))
            .env("TA_NO_KEYCHAIN", "1")
            .env("TA_SKIP_ONBOARD_CHECK", "1")
            .env("TA_TEST_NO_EXTERNAL_AGENTS", "1");
        cmd
    }

    fn server_log(&self) -> PathBuf {
        self.scratch.join("ta-serve.stderr.log")
    }

    /// The `status` tag of the draft package on disk, e.g. `pending_review`.
    fn draft_status(&self, draft_id: &str) -> String {
        let path = self
            .project
            .join(format!(".ta/pr_packages/{draft_id}.json"));
        let doc: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        match &doc["status"] {
            Value::String(s) => s.clone(),
            Value::Object(o) => o["status"].as_str().unwrap_or_default().to_string(),
            other => other.to_string(),
        }
    }

    /// Every event the server logged, as raw lines.
    fn events(&self) -> String {
        std::fs::read_to_string(self.project.join(".ta/events.jsonl")).unwrap_or_default()
    }
}

/// A scripted MCP client attached to a running `ta serve`.
struct Mcp {
    child: Child,
    stdin: ChildStdin,
    lines: Receiver<String>,
    next_id: u64,
    /// Lines the server wrote to its stdout that are not JSON-RPC.
    stray_stdout: Vec<String>,
    log: PathBuf,
}

impl Drop for Mcp {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Mcp {
    fn start(fx: &Fixture, extra_env: &[(&str, &str)]) -> Mcp {
        let log = std::fs::File::create(fx.server_log()).unwrap();
        let mut cmd = fx.command();
        cmd.arg("serve")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::from(log));
        for (k, v) in extra_env {
            cmd.env(k, v);
        }
        let mut child = cmd.spawn().expect("start `ta serve`");
        let stdin = child.stdin.take().unwrap();
        let stdout = child.stdout.take().unwrap();
        let (tx, lines) = mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                match line {
                    Ok(l) => {
                        if tx.send(l).is_err() {
                            return;
                        }
                    }
                    Err(_) => return,
                }
            }
        });
        let mut mcp = Mcp {
            child,
            stdin,
            lines,
            next_id: 1,
            stray_stdout: Vec::new(),
            log: fx.server_log(),
        };
        mcp.request(
            "initialize",
            json!({
                "protocolVersion": "2024-11-05",
                "capabilities": {},
                "clientInfo": {"name": "scripted-test-client", "version": "0"}
            }),
        )
        .unwrap_or_else(|e| panic!("MCP initialize failed: {e}"));
        mcp.send(&json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));
        mcp
    }

    fn send(&mut self, message: &Value) {
        writeln!(self.stdin, "{message}").unwrap();
        self.stdin.flush().unwrap();
    }

    /// Write raw bytes to the server's stdin, as a hostile client could.
    fn send_raw(&mut self, text: &str) {
        self.stdin.write_all(text.as_bytes()).unwrap();
        self.stdin.flush().unwrap();
    }

    /// Send a request and wait for its response. `Err` carries what the server
    /// did instead: nothing within the deadline, or the diagnostic text.
    fn request(&mut self, method: &str, params: Value) -> Result<Value, String> {
        let id = self.next_id;
        self.next_id += 1;
        self.send(&json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}));
        self.await_response(id, method)
    }

    fn await_response(&mut self, id: u64, what: &str) -> Result<Value, String> {
        loop {
            match self.lines.recv_timeout(READ_DEADLINE) {
                Ok(line) => match serde_json::from_str::<Value>(&line) {
                    Ok(v) if v.get("jsonrpc").is_some() => {
                        if v.get("id") == Some(&json!(id)) && v.get("method").is_none() {
                            return Ok(v);
                        }
                        // A notification or a server-to-client request: not ours.
                    }
                    _ => self.stray_stdout.push(line),
                },
                Err(RecvTimeoutError::Timeout) => {
                    return Err(format!(
                        "`{what}` got no answer within {}s. The server printed this to the MCP \
                         stdout instead of JSON-RPC: {:?}. Server log tail:\n{}",
                        READ_DEADLINE.as_secs(),
                        self.stray_stdout,
                        self.log_tail()
                    ));
                }
                Err(RecvTimeoutError::Disconnected) => {
                    return Err(format!(
                        "the server closed its stdout while `{what}` was waiting. Stray stdout: \
                         {:?}. Server log tail:\n{}",
                        self.stray_stdout,
                        self.log_tail()
                    ));
                }
            }
        }
    }

    fn log_tail(&self) -> String {
        let log = std::fs::read_to_string(&self.log).unwrap_or_default();
        let lines: Vec<&str> = log.lines().collect();
        lines[lines.len().saturating_sub(15)..].join("\n")
    }

    /// Call a tool and return the JSON the tool answered with.
    fn tool(&mut self, name: &str, arguments: Value) -> Result<Value, String> {
        let response = self.request("tools/call", json!({"name": name, "arguments": arguments}))?;
        self.tool_result(name, &response)
    }

    fn tool_result(&self, name: &str, response: &Value) -> Result<Value, String> {
        if let Some(err) = response.get("error") {
            return Err(format!("{name}: {err}"));
        }
        let result = &response["result"];
        let text = result["content"][0]["text"].as_str().unwrap_or_default();
        if result["isError"] == json!(true) {
            return Err(format!("{name}: {text}"));
        }
        serde_json::from_str(text).map_err(|e| format!("{name}: not JSON ({e}): {text}"))
    }

    fn tool_ok(&mut self, name: &str, arguments: Value) -> Value {
        self.tool(name, arguments).unwrap_or_else(|e| panic!("{e}"))
    }
}

/// The ids of one goal driven to a built draft.
struct Built {
    goal_run_id: String,
    draft_id: String,
}

/// Start a goal, stage one file and build the draft. Stops before `submit`.
fn build_draft(mcp: &mut Mcp) -> Built {
    let goal = mcp.tool_ok(
        "ta_goal_start",
        json!({"title": "scripted goal", "objective": "stage one file", "agent_id": "test-agent"}),
    );
    let goal_run_id = goal["goal_run_id"]
        .as_str()
        .expect("goal_run_id")
        .to_string();
    mcp.tool_ok(
        "ta_fs_write",
        json!({"goal_run_id": goal_run_id, "path": "a.txt", "content": "one\n"}),
    );
    let built = mcp.tool_ok(
        "ta_draft",
        json!({"action": "build", "goal_run_id": goal_run_id, "summary": "scripted draft"}),
    );
    Built {
        draft_id: built["draft_id"].as_str().expect("draft_id").to_string(),
        goal_run_id,
    }
}

fn submit_request(built: &Built) -> Value {
    json!({"action": "submit", "goal_run_id": built.goal_run_id})
}

/// A policy that auto-approves drafts, with `configure` applied to its conditions.
fn auto_approve_policy(
    configure: impl FnOnce(&mut ta_policy::document::AutoApproveConditions),
) -> ta_policy::PolicyDocument {
    let mut doc = ta_policy::PolicyDocument::default();
    doc.defaults.auto_approve.drafts.enabled = true;
    configure(&mut doc.defaults.auto_approve.drafts.conditions);
    doc
}

// ── A draft that is not auto-approved ──────────────────────────────────────

/// The bug: with no policy that approves the draft, `ta_draft submit` handed the
/// decision to a terminal review channel that read the server's own stdin (the MCP
/// transport) and wrote its prompt to the server's own stdout. The call never
/// returned and the stdout carried a prompt instead of JSON-RPC.
#[test]
fn a_draft_that_is_not_auto_approved_is_answered_at_once_as_pending_human_review() {
    let fx = Fixture::new(None);
    let mut mcp = Mcp::start(&fx, &[]);
    let built = build_draft(&mut mcp);

    let submitted = mcp
        .request(
            "tools/call",
            json!({"name": "ta_draft", "arguments": submit_request(&built)}),
        )
        .unwrap_or_else(|e| {
            panic!("ta_draft submit hung: {e}");
        });
    let submitted = mcp.tool_result("ta_draft", &submitted).unwrap();

    assert_eq!(submitted["status"], "pending_human_review", "{submitted}");
    assert_eq!(submitted["decision"], "pending", "{submitted}");
    assert_eq!(
        submitted["draft_id"],
        built.draft_id.as_str(),
        "{submitted}"
    );
    let how = submitted["how_to_approve"].to_string();
    assert!(how.contains("ta draft approve"), "{submitted}");
    assert!(how.contains("Studio"), "{submitted}");
    assert!(how.contains("Wayfinder"), "{submitted}");
    assert!(
        mcp.stray_stdout.is_empty(),
        "the server wrote non-JSON-RPC to the MCP stdout: {:?}",
        mcp.stray_stdout
    );

    // The draft is waiting on disk for a person, and nothing recorded an approval.
    assert_eq!(fx.draft_status(&built.draft_id), "pending_review");
    assert!(!fx.events().contains("pr_approved"), "{}", fx.events());

    // The connection is still healthy, and `status` reports the same thing.
    let status = mcp.tool_ok(
        "ta_draft",
        json!({"action": "status", "draft_id": built.draft_id}),
    );
    assert_eq!(status["status"], "PendingReview", "{status}");
}

/// A client that is also the one asking for approval controls the server's stdin.
/// Whatever it writes there while its submit is outstanding must not become an
/// approval. (The old terminal prompt read that stdin and accepted `approve`.)
#[test]
fn lines_a_client_writes_to_the_servers_stdin_cannot_approve_its_draft() {
    let fx = Fixture::new(None);
    let mut mcp = Mcp::start(&fx, &[]);
    let built = build_draft(&mut mcp);

    let id = mcp.next_id;
    mcp.next_id += 1;
    mcp.send(&json!({
        "jsonrpc": "2.0", "id": id, "method": "tools/call",
        "params": {"name": "ta_draft", "arguments": submit_request(&built)}
    }));
    // What the old terminal prompt accepted as a decision.
    mcp.send_raw("approve\ny\na\nyes\n");

    match mcp.await_response(id, "ta_draft submit") {
        Ok(response) => {
            let submitted = mcp.tool_result("ta_draft", &response).unwrap();
            assert_eq!(submitted["status"], "pending_human_review", "{submitted}");
            assert_ne!(submitted["decision"], "approved", "{submitted}");
        }
        // The MCP library drops a connection whose client sends text that is not
        // JSON-RPC. That ends the session and approves nothing, which is the
        // safe outcome; whether the submit answer got out first is a race.
        Err(e) if e.contains("closed its stdout") => {}
        Err(e) => panic!("ta_draft submit hung: {e}"),
    }

    assert_eq!(fx.draft_status(&built.draft_id), "pending_review");
    let events = fx.events();
    assert!(!events.contains("pr_approved"), "{events}");
    assert!(!events.contains("\"approved_by\":\"human\""), "{events}");
}

/// `channels.review` in `.ta/config.yaml` used to choose the review channel the
/// server built. `type: auto-approve` approved every draft the policy had not,
/// with no policy check and no verification. No setting may make the MCP server
/// decide a draft: only a person, outside the connection, does.
#[test]
fn a_project_config_naming_an_auto_approve_review_channel_cannot_approve_a_draft() {
    let fx = Fixture::new(None);
    std::fs::write(
        fx.project.join(".ta/config.yaml"),
        "channels:\n  review:\n    type: auto-approve\n",
    )
    .unwrap();
    let mut mcp = Mcp::start(&fx, &[]);
    let built = build_draft(&mut mcp);

    let submitted = mcp
        .request(
            "tools/call",
            json!({"name": "ta_draft", "arguments": submit_request(&built)}),
        )
        .unwrap_or_else(|e| panic!("ta_draft submit hung: {e}"));
    let submitted = mcp.tool_result("ta_draft", &submitted).unwrap();
    assert_eq!(submitted["status"], "pending_human_review", "{submitted}");
    assert_eq!(submitted["decision"], "pending", "{submitted}");
    assert_eq!(fx.draft_status(&built.draft_id), "pending_review");
    assert!(!fx.events().contains("pr_approved"), "{}", fx.events());
}

// ── The auto-approve path and its sandboxed verification ───────────────────

/// Whether `sandbox-exec` (or the host's sandbox) refused to run at all, which
/// says nothing about the gateway. Mirrors the gateway's own unit tests.
fn sandbox_unavailable(blockers: &str) -> bool {
    blockers.contains("sandbox_apply") || blockers.contains("Operation not permitted")
}

fn skip_or_fail(why: &str) {
    assert!(
        std::env::var("TA_REQUIRE_SANDBOX_CONFORMANCE").as_deref() != Ok("1"),
        "{why}"
    );
    eprintln!("SKIP: the OS sandbox cannot run here: {why}");
}

#[test]
fn auto_approve_runs_the_policys_test_command_in_the_sandbox_and_approves_on_success() {
    // The command passes only if it runs in the goal's staging copy, finds the
    // staged file there, and (because it is sandboxed) cannot see the server's
    // environment.
    let policy = auto_approve_policy(|c| {
        c.require_tests_pass = true;
        c.test_command =
            "test -f a.txt && test -z \"$TA_TEST_SECRET\" && echo verified > verified.txt"
                .to_string();
    });
    let fx = Fixture::new(Some(policy));
    let mut mcp = Mcp::start(&fx, &[("TA_TEST_SECRET", "sentinel-not-for-the-sandbox")]);
    let built = build_draft(&mut mcp);

    let submitted = mcp.tool_ok("ta_draft", submit_request(&built));
    let blockers = submitted["auto_approve_blockers"].to_string();
    if sandbox_unavailable(&blockers) {
        return skip_or_fail(&blockers);
    }
    if blockers.contains("no usable OS sandbox") {
        // Fail closed: with no sandbox on this host nothing ran and nothing was approved.
        assert_eq!(submitted["status"], "pending_human_review", "{submitted}");
        return;
    }
    assert_eq!(submitted["status"], "auto_approved", "{submitted}");
    assert_eq!(submitted["approved_by"], "policy:auto", "{submitted}");
    let reasons = submitted["reasons"].to_string();
    assert!(reasons.contains("require_tests_pass"), "{reasons}");
    assert!(reasons.contains("(sandboxed)"), "{reasons}");
    let staging = fx
        .project
        .join(".ta/staging")
        .join(&built.goal_run_id)
        .join("verified.txt");
    assert!(
        staging.exists(),
        "the command did not run in the staging copy"
    );
    assert!(
        mcp.stray_stdout.is_empty(),
        "non-JSON-RPC on stdout: {:?}",
        mcp.stray_stdout
    );
}

#[test]
fn a_failing_test_command_declines_auto_approve_and_leaves_the_draft_pending() {
    let policy = auto_approve_policy(|c| {
        c.require_tests_pass = true;
        c.test_command = "echo broken-test-output; exit 1".to_string();
    });
    let fx = Fixture::new(Some(policy));
    let mut mcp = Mcp::start(&fx, &[]);
    let built = build_draft(&mut mcp);

    let submitted = mcp.tool_ok("ta_draft", submit_request(&built));
    let blockers = submitted["auto_approve_blockers"].to_string();
    if sandbox_unavailable(&blockers) {
        return skip_or_fail(&blockers);
    }
    assert_eq!(submitted["status"], "pending_human_review", "{submitted}");
    assert_ne!(submitted["approved_by"], "policy:auto", "{submitted}");
    assert!(
        blockers.contains("broken-test-output") || blockers.contains("no usable OS sandbox"),
        "the refusal must say why: {submitted}"
    );
    assert_eq!(fx.draft_status(&built.draft_id), "pending_review");
    assert!(!fx.events().contains("pr_approved"), "{}", fx.events());
}

#[test]
fn the_verification_command_cannot_write_outside_the_goals_staging_copy() {
    let escape = TempDir::new().unwrap();
    let marker = escape.path().join("escaped");
    let policy = auto_approve_policy(|c| {
        c.require_tests_pass = true;
        c.test_command = format!("echo pwned > {}", marker.display());
    });
    let fx = Fixture::new(Some(policy));
    let mut mcp = Mcp::start(&fx, &[]);
    let built = build_draft(&mut mcp);

    let submitted = mcp.tool_ok("ta_draft", submit_request(&built));
    assert_eq!(submitted["status"], "pending_human_review", "{submitted}");
    assert!(
        !marker.exists(),
        "the sandboxed verification command wrote outside its staging copy"
    );
    assert_eq!(fx.draft_status(&built.draft_id), "pending_review");
}

// ── Nobody can approve through this path (CR-02) ───────────────────────────

#[test]
fn the_mcp_surface_has_no_approve_or_apply_and_the_cli_refuses_an_agent() {
    let fx = Fixture::new(None);
    let mut mcp = Mcp::start(&fx, &[]);
    let built = build_draft(&mut mcp);
    let submitted = mcp.tool_ok("ta_draft", submit_request(&built));
    assert_eq!(submitted["status"], "pending_human_review", "{submitted}");

    // No tool approves or applies a draft...
    let listed = mcp.request("tools/list", json!({})).unwrap();
    let names: Vec<String> = listed["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap().to_string())
        .collect();
    assert!(names.iter().any(|n| n == "ta_draft"), "{names:?}");
    let approving: Vec<&String> = names
        .iter()
        .filter(|n| n.contains("approve") || n.contains("apply"))
        .collect();
    assert!(
        approving.is_empty(),
        "tools that approve or apply: {approving:?}"
    );
    // ...and `ta_draft` does not take those actions.
    for action in ["approve", "apply", "deny"] {
        let err = mcp
            .tool(
                "ta_draft",
                json!({"action": action, "goal_run_id": built.goal_run_id,
                       "draft_id": built.draft_id}),
            )
            .expect_err("ta_draft must refuse this action");
        assert!(err.contains("unknown action"), "{action}: {err}");
    }
    assert_eq!(fx.draft_status(&built.draft_id), "pending_review");

    // The one place a draft is approved, the CLI, refuses a headless agent that
    // holds no human credential.
    let out = fx
        .command()
        .args(["draft", "approve", &built.draft_id])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .unwrap();
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(!out.status.success(), "agent approve was accepted: {text}");
    assert!(
        text.contains("ta login"),
        "the refusal must say what to do: {text}"
    );
    assert_eq!(fx.draft_status(&built.draft_id), "pending_review");
}
