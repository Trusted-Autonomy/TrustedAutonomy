# Plugin Authoring Quickstart

> **Note:** This guide covers **Channel/Listener**-category plugins specifically (long-running delivery adapters), plus the runtime-plugin protocol in "Runtime Plugins (`ta-runtime-<name>`)" below. For the **Plugin** category (VCS/messaging/social/agent/tool/db/release — call/response, `plugin.toml`, `.ta/plugins/<kind>/<name>/`), see `docs/USAGE.md` → "Authoring a Plugin".

This guide walks you through building a TA channel plugin from scratch. By the end you will have a working plugin that delivers agent questions to an external service and integrates with the TA review workflow.

## Overview

Channel plugins are out-of-process delivery adapters. When an agent calls `ta_ask_human`, the TA daemon needs to get that question in front of a human reviewer. Built-in channels (terminal, webhook, auto-approve) cover common cases, but plugins let you deliver questions anywhere: Slack, Microsoft Teams, PagerDuty, SMS, a custom dashboard, or anything else with an API.

Plugins run as separate processes in any language -- Rust, Python, Go, TypeScript, shell scripts. TA communicates with them using one of two protocols:

| Protocol | How it works | Best for |
|----------|-------------|----------|
| **json-stdio** | TA spawns the plugin, sends a question as JSON on stdin, reads the result from stdout | Local tools, scripts, CLIs, compiled binaries |
| **http** | TA POSTs the question as JSON to a URL and reads the result from the response body | Cloud functions, webhooks, long-running services |

## How Plugins Work

The lifecycle of a single question delivery:

1. An agent calls `ta_ask_human` with a question for the human reviewer.
2. The daemon serializes the question as a `ChannelQuestion` JSON object.
3. For **json-stdio** plugins: the daemon spawns the plugin process and writes the JSON to stdin. The plugin reads it, delivers the question (posts a Slack message, sends an email, etc.), and writes a `DeliveryResult` JSON object to stdout.
4. For **http** plugins: the daemon POSTs the JSON to the plugin's `deliver_url` and reads the `DeliveryResult` from the response body.
5. The human responds through the external channel (clicks a button, replies to a thread, answers an email).
6. The response flows back to TA via `POST {callback_url}/api/interactions/{interaction_id}/respond`.

The plugin is only responsible for steps 3-4 (delivering the question and confirming delivery). Step 6 is handled by your service posting back to the TA daemon's API.

## Quick Start: Minimal Python Plugin

Here is a complete working plugin in Python. It reads a question from stdin, prints it to stderr for debugging, and returns a success result.

### Directory structure

```
plugins/my-notifier/
  channel.toml
  channel_plugin.py
```

### channel.toml

```toml
name = "my-notifier"
version = "0.1.0"
command = "python3"
args = ["-u", "channel_plugin.py"]
protocol = "json-stdio"
capabilities = ["deliver_question"]
description = "Posts agent questions to my notification service"
timeout_secs = 30
```

### channel_plugin.py

```python
#!/usr/bin/env python3
import json
import sys
import urllib.request

def deliver_question(question):
    """Post the question to a webhook and return a DeliveryResult."""
    webhook_url = "https://hooks.example.com/ta-reviews"

    payload = json.dumps({
        "text": question["question"],
        "context": question.get("context"),
        "choices": question.get("choices", []),
        "callback": f"{question['callback_url']}/api/interactions/{question['interaction_id']}/respond",
    }).encode()

    req = urllib.request.Request(
        webhook_url,
        data=payload,
        headers={"Content-Type": "application/json"},
    )

    try:
        with urllib.request.urlopen(req, timeout=10) as resp:
            body = json.loads(resp.read())
            return {
                "channel": "my-notifier",
                "delivery_id": body.get("id", "unknown"),
                "success": True,
                "error": None,
            }
    except Exception as e:
        return {
            "channel": "my-notifier",
            "delivery_id": "",
            "success": False,
            "error": str(e),
        }

def main():
    line = sys.stdin.readline().strip()
    if not line:
        json.dump(
            {"channel": "my-notifier", "delivery_id": "", "success": False,
             "error": "No input received on stdin"},
            sys.stdout,
        )
        print()
        sys.exit(1)

    try:
        question = json.loads(line)
    except json.JSONDecodeError as e:
        json.dump(
            {"channel": "my-notifier", "delivery_id": "", "success": False,
             "error": f"Invalid JSON input: {e}"},
            sys.stdout,
        )
        print()
        sys.exit(1)

    result = deliver_question(question)
    json.dump(result, sys.stdout)
    print()  # Newline after JSON

if __name__ == "__main__":
    main()
```

Test it locally:

```bash
echo '{"interaction_id":"abc-123","goal_id":"goal-1","question":"Approve this draft?","context":"Agent finished editing auth.rs","response_hint":"yes_no","choices":[],"turn":1,"callback_url":"http://localhost:4100"}' \
  | python3 plugins/my-notifier/channel_plugin.py
```

You should see a JSON result on stdout and a debug line on stderr.

## JSON Schemas

### ChannelQuestion (input -- read from stdin)

```json
{
  "interaction_id": "550e8400-e29b-41d4-a716-446655440000",
  "goal_id": "7c9e6679-7425-40de-944b-e07fc1f90ae7",
  "question": "The draft modifies 3 files in crates/ta-daemon/. Approve?",
  "context": "Agent completed task: refactor session handling",
  "response_hint": "yes_no",
  "choices": [],
  "turn": 1,
  "callback_url": "http://localhost:4100"
}
```

| Field | Type | Description |
|-------|------|-------------|
| `interaction_id` | string (UUID) | Unique ID for this question. Use this when posting the human's response back. |
| `goal_id` | string (UUID) | The goal this question belongs to. |
| `question` | string | The question text to show the reviewer. |
| `context` | string or null | What the agent was doing when it asked the question. |
| `response_hint` | string | One of `"freeform"`, `"yes_no"`, or `"choice"`. Tells you how to render the response UI. |
| `choices` | string[] | When `response_hint` is `"choice"`, the list of options to present. |
| `turn` | integer | Conversation turn number (starts at 1). |
| `callback_url` | string | Base URL of the TA daemon. Post responses to `{callback_url}/api/interactions/{interaction_id}/respond`. |

### DeliveryResult (output -- write to stdout)

```json
{
  "channel": "my-notifier",
  "delivery_id": "msg-550e8400",
  "success": true,
  "error": null
}
```

| Field | Type | Description |
|-------|------|-------------|
| `channel` | string | Your plugin's channel name (must match the `name` in `channel.toml`). |
| `delivery_id` | string | A channel-specific identifier for the delivered message (Slack message timestamp, email message-id, etc.). Can be empty on failure. |
| `success` | boolean | Whether the question was successfully delivered. |
| `error` | string or null | Error message if delivery failed. Null on success. |

### Human Response (POST back to TA)

When a human responds through your channel, post their answer back:

```
POST {callback_url}/api/interactions/{interaction_id}/respond
Content-Type: application/json

{
  "response": "approved"
}
```

The `response` field is a free-form string. For `yes_no` hints, use `"approved"` or `"denied"`. For `choice` hints, use the exact choice text. For `freeform` hints, pass through whatever the human typed.

## Manifest Format (channel.toml)

Every plugin needs a `channel.toml` file in its directory. This tells TA how to find and run the plugin.

### json-stdio plugin

```toml
name = "my-notifier"
version = "0.1.0"
command = "python3"
args = ["-u", "channel_plugin.py"]
protocol = "json-stdio"
capabilities = ["deliver_question"]
description = "Posts agent questions to my notification service"
timeout_secs = 30
```

### http plugin

```toml
name = "my-cloud-reviewer"
version = "0.1.0"
protocol = "http"
deliver_url = "https://my-service.example.com/ta/deliver"
auth_token_env = "MY_SERVICE_TOKEN"
capabilities = ["deliver_question"]
description = "Sends review questions to my cloud review service"
timeout_secs = 30
```

| Field | Required | Description |
|-------|----------|-------------|
| `name` | yes | Plugin name. Used in config references and logs. |
| `version` | yes | Semver version string. |
| `protocol` | yes | `"json-stdio"` or `"http"`. |
| `command` | json-stdio only | The executable to run. |
| `args` | no | Arguments to pass to the command. |
| `deliver_url` | http only | URL where TA will POST the question JSON. Must start with `http://` or `https://`. |
| `auth_token_env` | no | Name of an environment variable containing an auth token. TA reads this at startup and sends it as a `Bearer` token in the `Authorization` header for http plugins. |
| `capabilities` | yes | List of capabilities. Currently only `["deliver_question"]` is used. |
| `description` | no | Human-readable description. Shown in `ta plugin list`. |
| `timeout_secs` | no | How long TA waits for the plugin to respond before timing out. Default: 30. |
| `build_command` | no | Shell command to build the plugin from source (e.g., `"cargo build --release"`). Used by `ta plugin build`. |

## Installing Your Plugin

### From a local directory

```bash
# Install to the current project (.ta/plugins/channels/my-notifier/)
ta plugin install ./plugins/my-notifier

# Install globally (~/.config/ta/plugins/channels/my-notifier/)
ta plugin install ./plugins/my-notifier --global
```

### Validate installed plugins

```bash
# Check that all discovered plugins have valid manifests
ta plugin validate

# List all installed plugins with their protocols and status
ta plugin list
```

### Build Rust plugins from source

If your plugin is a Rust crate in the `plugins/` directory with both `Cargo.toml` and `channel.toml`:

```bash
# Build a specific plugin
ta plugin build my-notifier

# Build all plugins in plugins/
ta plugin build --all
```

This runs `cargo build --release` (or your custom `build_command`), then copies the binary and manifest to `.ta/plugins/channels/<name>/`.

### Verify channel registration

```bash
# Show all active channels, including plugins
ta config channels

# Validate that each channel can be reached
ta config channels --check
```

## Rust Plugin Template

For compiled plugins with better performance and type safety, use Rust. Here is a minimal skeleton.

### Cargo.toml

```toml
[package]
name = "ta-channel-my-notifier"
version = "0.1.0"
edition = "2021"

[[bin]]
name = "ta-channel-my-notifier"
path = "src/main.rs"

[dependencies]
serde = { version = "1", features = ["derive"] }
serde_json = "1"
```

### src/main.rs

```rust
use std::io::{self, BufRead, Write};
use serde::{Deserialize, Serialize};

#[derive(Debug, Deserialize)]
struct ChannelQuestion {
    interaction_id: String,
    #[allow(dead_code)]
    goal_id: String,
    question: String,
    context: Option<String>,
    response_hint: String,
    #[serde(default)]
    choices: Vec<String>,
    #[serde(default = "default_turn")]
    turn: u32,
    callback_url: String,
}

fn default_turn() -> u32 { 1 }

#[derive(Debug, Serialize)]
struct DeliveryResult {
    channel: String,
    delivery_id: String,
    success: bool,
    error: Option<String>,
}

fn deliver(question: &ChannelQuestion) -> DeliveryResult {
    // TODO: Replace with your delivery logic.
    eprintln!(
        "[my-notifier] Delivering question {}: {}",
        question.interaction_id, question.question
    );

    DeliveryResult {
        channel: "my-notifier".into(),
        delivery_id: format!("msg-{}", question.interaction_id),
        success: true,
        error: None,
    }
}

fn main() {
    let stdin = io::stdin();
    let line = match stdin.lock().lines().next() {
        Some(Ok(line)) => line,
        _ => {
            let result = DeliveryResult {
                channel: "my-notifier".into(),
                delivery_id: String::new(),
                success: false,
                error: Some("No input received on stdin".into()),
            };
            serde_json::to_writer(io::stdout(), &result).ok();
            println!();
            std::process::exit(1);
        }
    };

    let question: ChannelQuestion = match serde_json::from_str(&line) {
        Ok(q) => q,
        Err(e) => {
            let result = DeliveryResult {
                channel: "my-notifier".into(),
                delivery_id: String::new(),
                success: false,
                error: Some(format!("Invalid JSON input: {e}")),
            };
            serde_json::to_writer(io::stdout(), &result).ok();
            println!();
            std::process::exit(1);
        }
    };

    let result = deliver(&question);
    serde_json::to_writer(io::stdout(), &result).ok();
    println!();
}
```

### channel.toml

```toml
name = "my-notifier"
version = "0.1.0"
command = "ta-channel-my-notifier"
protocol = "json-stdio"
capabilities = ["deliver_question"]
description = "My custom channel plugin"
timeout_secs = 30
```

Build and install:

```bash
ta plugin build my-notifier
```

## HTTP Callback Protocol

Use the HTTP protocol when your plugin runs as a long-lived service rather than a spawned process. This is the right choice for cloud functions, webhook endpoints, and always-on services.

### How it works

1. TA reads the plugin's `deliver_url` and optional `auth_token_env` from the manifest or daemon config.
2. When a question needs delivery, TA sends:
   ```
   POST {deliver_url}
   Content-Type: application/json
   Authorization: Bearer {token}   # only if auth_token_env is set

   { ... ChannelQuestion JSON ... }
   ```
3. Your service processes the request and returns a `DeliveryResult` in the response body.

### Example: daemon.toml inline config

```toml
[[channels.external]]
name = "pagerduty"
protocol = "http"
deliver_url = "https://my-service.example.com/ta/deliver"
auth_token_env = "TA_PAGERDUTY_TOKEN"
```

### Example: minimal HTTP handler (Python/Flask)

```python
from flask import Flask, request, jsonify

app = Flask(__name__)

@app.route("/ta/deliver", methods=["POST"])
def deliver():
    question = request.json
    # Deliver the question to your service...
    return jsonify({
        "channel": "pagerduty",
        "delivery_id": "incident-456",
        "success": True,
        "error": None,
    })
```

### Posting responses back

When the human responds through your service, forward the response to the TA daemon:

```
POST {callback_url}/api/interactions/{interaction_id}/respond
Content-Type: application/json

{"response": "approved"}
```

The `callback_url` and `interaction_id` are included in every `ChannelQuestion`, so your service has everything it needs to close the loop.

## Testing Your Plugin

### Manual stdin/stdout test

The fastest way to verify your plugin works:

```bash
echo '{"interaction_id":"test-001","goal_id":"goal-001","question":"Approve this draft?","context":"Agent edited 2 files","response_hint":"yes_no","choices":[],"turn":1,"callback_url":"http://localhost:4100"}' \
  | python3 plugins/my-notifier/channel_plugin.py
```

Expected stdout (one JSON line):

```json
{"channel": "my-notifier", "delivery_id": "msg-test-001", "success": true, "error": null}
```

### Validate the manifest

```bash
ta plugin validate
```

This checks that all discovered plugins have valid `channel.toml` files and that required fields are present for each protocol.

### Verify TA sees your plugin

```bash
ta config channels
```

Your plugin should appear in the output with its name, protocol, and capabilities.

### Test error handling

Send invalid input and confirm your plugin returns a proper error result instead of crashing:

```bash
echo 'not-json' | python3 plugins/my-notifier/channel_plugin.py
echo '' | python3 plugins/my-notifier/channel_plugin.py
```

Both should produce a `DeliveryResult` with `"success": false` and a descriptive `"error"` string.

## Configuring TA to Use Your Plugin

### Option 1: Plugin discovery (recommended)

Install the plugin and TA discovers it automatically:

```bash
ta plugin install ./plugins/my-notifier
```

Then reference it in `.ta/config.yaml`:

```yaml
channels:
  review:
    - type: terminal
    - type: my-notifier
  strategy: first_response
```

### Option 2: Inline config in daemon.toml

Skip installation entirely and register the plugin inline:

```toml
# .ta/daemon.toml

[[channels.external]]
name = "my-notifier"
command = "python3 -u /path/to/channel_plugin.py"
protocol = "json-stdio"
```

### Option 3: Set as default channel

To have all `ta_ask_human` questions go to your plugin by default:

```toml
# .ta/daemon.toml

[channels]
default_channels = ["my-notifier"]
```

### Plugin discovery order

TA resolves plugins in this order. If two plugins share the same name, the first match wins:

1. `[[channels.external]]` in `daemon.toml` (inline config)
2. `.ta/plugins/channels/*/channel.toml` (project-local installs)
3. `~/.config/ta/plugins/channels/*/channel.toml` (user-global installs)

## Starter Templates

TA ships with working plugin skeletons in three languages. Copy one to get started:

```bash
cp -r templates/channel-plugins/python plugins/my-notifier
cp -r templates/channel-plugins/node   plugins/my-notifier
cp -r templates/channel-plugins/go     plugins/my-notifier
```

Edit `channel.toml` to set your plugin name, then implement the delivery logic in the main file.

## Published Plugin Repos

These are standalone repos you can clone, fork, or use as references for building your own plugins:

| Plugin | Repo | Description |
|--------|------|-------------|
| Discord | [Trusted-Autonomy/ta-channel-discord](https://github.com/Trusted-Autonomy/ta-channel-discord) | Discord embeds with buttons, slash commands, and progress streaming |
| Slack | [Trusted-Autonomy/ta-channel-slack](https://github.com/Trusted-Autonomy/ta-channel-slack) | Slack Block Kit messages (send-only starter; inbound planned) |

Install either plugin with:

```bash
ta setup resolve   # if declared in .ta/project.toml
```

or download a pre-built binary directly from the repo's GitHub Releases page.

## Publishing Your Plugin

Once your plugin works locally you can publish it as a GitHub Release so others can install it via `ta setup resolve`.

### Tarball format

TA expects tarballs named:

```
{plugin-name}-{version}-{platform}.tar.gz
```

where `{platform}` is one of:

| Platform | Value |
|----------|-------|
| macOS Apple Silicon | `aarch64-apple-darwin` |
| macOS Intel | `x86_64-apple-darwin` |
| Linux x86_64 | `x86_64-unknown-linux-musl` |
| Linux ARM64 | `aarch64-unknown-linux-musl` |
| Windows x86_64 | `x86_64-pc-windows-msvc` |

Each tarball must contain the plugin binary and its `channel.toml` manifest:

```
ta-channel-myplugin-0.1.0-aarch64-apple-darwin.tar.gz
  ├── ta-channel-myplugin     (binary)
  └── channel.toml            (manifest)
```

### GitHub Actions release workflow

Copy `.github/workflows/release.yml` from the [ta-channel-discord repo](https://github.com/Trusted-Autonomy/ta-channel-discord) into your plugin repo. It builds cross-platform binaries and publishes tarballs whenever you push a `v*` tag.

To publish your first release:

```bash
git tag v0.1.0
git push origin v0.1.0
```

The workflow will build for all four platforms and create a GitHub Release with the tarballs.

### Declaring your plugin in project.toml

Users can then install your plugin with a single `ta setup resolve` call by declaring it in `.ta/project.toml`:

```toml
[plugins.myplugin]
type    = "channel"
version = ">=0.1.0"
source  = "github:your-org/ta-channel-myplugin"
```

The `github:` source scheme uses the same tarball naming convention, so no registry registration is needed.

### SHA-256 checksums

Include a `.sha256` file alongside each tarball for integrity verification. The release workflow above generates these automatically using `sha256sum`.

## Runtime Plugins (`ta-runtime-<name>`)

A runtime plugin is a different kind of plugin from a channel plugin: it launches the agent process itself inside a custom environment (a container, a VM, a remote host). TA starts the plugin executable once per goal, keeps it running, and talks to it over its stdin and stdout. This section is the protocol reference. The reference implementation of the TA side is `crates/ta-runtime/src/plugin.rs`.

An agent selects a runtime plugin with `runtime.name` in its agent YAML. TA looks for an executable named `ta-runtime-<name>` on your `$PATH`. It never searches the project, so a cloned repository cannot supply a runtime.

### Message format

Both directions use newline-delimited JSON: one JSON object per line, UTF-8, at most 4 MiB per line.

TA sends **requests**; the plugin answers each with exactly one **response**:

```
TA -> plugin:  {"method":"status","params":{"agent_id":"a1"}}
plugin -> TA:  {"ok":true,"result":{"state":"running","exit_code":null}}
           or  {"ok":false,"error":"no such agent: a1"}
```

TA has one request outstanding at a time and calls are strictly ordered. A response with `"ok":false` fails that call only; the session stays usable.

While a request is outstanding the plugin may send **notifications**: JSON objects with a `method` and no `ok`. They need no reply. TA defines one:

```
plugin -> TA:  {"method":"heartbeat","params":{"message":"pulling layer 3/8"}}
```

`params.message` is optional; TA shows the last one in a timeout error. A notification with any other `method` is ignored but still counts as progress, so a plugin written against a newer protocol keeps working with an older TA.

**stdout is for protocol messages only.** Write logs to stderr; TA prints each stderr line prefixed with `[runtime plugin <name>]`. A stdout line that is not a response or a notification (for example a stray `print` or a progress bar) stops the plugin and fails the call, because TA can no longer trust the stream. Blank lines are ignored.

### Methods

| Method | When | `params` | `result` |
|--------|------|----------|----------|
| `handshake` | First call | `protocol_version` (1), `ta_version`, `heartbeat` (`true`: TA understands heartbeats), `idle_limits_secs` (`{"spawn":N,"call":N}`, the limits in force) | `protocol_version` (must be 1), `plugin_version`, `capabilities` (list of strings) |
| `spawn` | Start an agent | `agent_id`, `command`, `args`, `env`, `working_dir`, `stdin_mode`, `stdout_mode`, `options` | `agent_id`, `pid` (or `null`), `transport` (`{"type":"stdio"}`, `{"type":"unix","path":...}` or `{"type":"tcp","host":...,"port":...,"tls":...}`) |
| `status` | Polled about every 500 ms while TA waits for the agent | `agent_id` | `state` (`running`, `exited` or `unknown`), `exit_code` |
| `stop` | Stop an agent | `agent_id`, `grace_secs` | `{}` |
| `shutdown` | End of the session | `{}` | `{}`; the plugin exits after replying |

Details that matter:

- **Exit codes.** When `state` is `exited`, `exit_code` is required: TA does not guess a code for an agent that may have failed. Report `128 + signal` for an agent killed by a signal. Codes are taken modulo 256 on Unix.
- **`unknown`.** Report it only briefly. If a plugin reports `unknown` for longer than `call_idle_secs`, TA stops waiting and returns an error.
- **`env`.** TA removes `LD_PRELOAD`, `LD_LIBRARY_PATH`, `LD_AUDIT` and every `DYLD_*` variable from `spawn.env` and from the environment the plugin itself starts with. Do not re-add them for the agent.
- **`options`.** The agent's `runtime.options` map, sent as written (`{}` when the user set none). You own what each option means. TA never prints option values in its own logs.
- **Exit on stdin EOF.** TA ends a session by sending `shutdown` and then closing the plugin's stdin. A plugin must exit when its stdin reaches end-of-file, even without a `shutdown`. The plugin runs in its own process group (Unix), so a Ctrl-C in the terminal does not reach it directly.

### Deadlines: progress, not wall-clock time

A step like pulling an image can legitimately take many minutes, so TA does not put a fixed wall-clock limit on a call. It limits **silence**. A call fails only when the plugin has shown no progress for the method's idle limit, or has been running for the absolute limit.

Progress is any of:

- a response or a notification (including `heartbeat`) on stdout,
- any output on stderr.

Each one restarts the idle timer. Blank stdout lines do not.

| Method | Idle limit (config key) | Default |
|--------|-------------------------|---------|
| `handshake` | `handshake_idle_secs` | 30 s |
| `spawn` | `spawn_idle_secs` | 600 s |
| `status`, `stop`, any other | `call_idle_secs` | 60 s |
| `shutdown` | `shutdown_grace_secs` (also how long the plugin then has to exit) | 10 s |
| every method, absolute | `max_call_secs` | 3600 s |

Users set these keys under `runtime.plugin_timeouts` in the agent YAML (see [USAGE.md](USAGE.md), "Runtime Adapter"). Every value is a whole number of seconds, at least 1.

One plugin process serves every goal that uses it, so a timeout is handled in steps:

1. A call that times out fails alone. TA leaves the plugin running and drops that call's late answer. The error names the plugin, the method, the limit that fired and the config key to change, and says TA gave up on this call only.
2. If the plugin also leaves the *next* call unanswered, TA decides it is stuck, kills it and everything it started (the whole process group on Unix, `taskkill /T /F` on Windows) and reaps it. The error says an earlier call went unanswered.
3. A timeout during `handshake` or `shutdown`, or output on stdout that is not protocol, kills the plugin at once.
4. After a kill, or if the plugin exits, the next `spawn` starts a new process and sends it a fresh `handshake`. A plugin must tolerate being started again.
5. A call for an agent that the old process was running fails at once with "runtime plugin '<name>' was restarted after agent <id> was started ... start the goal again". It is not sent to the new process.

Because the protocol has no request ids and no cancel message, answer requests in order. A late answer to a call TA gave up on is dropped, so a plugin may answer late. TA does not stop the containers or VMs of a plugin it killed, because the plugin was their only supervisor. A plugin that is slow on `spawn` may finish the spawn after TA gave up and leave an agent nobody supervises.

**Plugins that never send a heartbeat still work.** They only have to answer within the idle limit, or write to stderr while they are busy. Send heartbeats when a step is quiet for longer than the limit (an image pull that prints nothing, a VM boot). A heartbeat every 10 seconds or so is plenty; the handshake tells you the limits in force in `idle_limits_secs`.

### Example: a plugin that pulls an image

```python
#!/usr/bin/env python3
import json, sys, time

def send(message):
    sys.stdout.write(json.dumps(message) + "\n")
    sys.stdout.flush()

def pull_image():
    for layer in range(1, 9):
        # Quiet work: tell TA we are alive (it would otherwise give up after spawn_idle_secs).
        send({"method": "heartbeat", "params": {"message": f"pulling layer {layer}/8"}})
        time.sleep(30)

for line in sys.stdin:  # EOF on stdin: TA is done with us, so leave the loop and exit
    request = json.loads(line)
    method, params = request["method"], request["params"]
    if method == "handshake":
        send({"ok": True, "result": {"protocol_version": 1, "plugin_version": "0.1.0", "capabilities": []}})
    elif method == "spawn":
        pull_image()
        send({"ok": True, "result": {"agent_id": params["agent_id"], "pid": None, "transport": {"type": "stdio"}}})
    elif method == "status":
        send({"ok": True, "result": {"state": "running", "exit_code": None}})
    elif method == "stop":
        send({"ok": True, "result": {}})
    elif method == "shutdown":
        send({"ok": True, "result": {}})
        break
    else:
        send({"ok": False, "error": f"unknown method: {method}"})
```

Try the protocol by hand before wiring it to TA:

```bash
printf '%s\n' '{"method":"handshake","params":{"protocol_version":1}}' | ./ta-runtime-myruntime
```

## Reference

- [USAGE.md -- Channel Plugins](USAGE.md) -- full CLI reference for `ta plugin` and `ta config channels` commands
- [plugins-architecture-guidance.md](plugins-architecture-guidance.md) -- broader plugin architecture, event hooks, and design principles
- [Trusted-Autonomy/ta-channel-discord](https://github.com/Trusted-Autonomy/ta-channel-discord) -- production Rust plugin (Discord)
- [Trusted-Autonomy/ta-channel-slack](https://github.com/Trusted-Autonomy/ta-channel-slack) -- production Rust plugin (Slack, send-only)
- `plugins/ta-channel-slack/` -- local source of the Slack plugin (Slack Block Kit integration)
- `plugins/ta-channel-discord/` -- local source of the Discord plugin (Discord embeds with buttons)
- `plugins/ta-channel-email/` -- production Rust plugin example (SMTP delivery with IMAP polling)
- `templates/channel-plugins/` -- starter templates for Python, Node.js, and Go
