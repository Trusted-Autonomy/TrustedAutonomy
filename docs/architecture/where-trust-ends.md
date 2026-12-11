# How the pieces fit, and where trust ends

This page is a short map. It does not say TA is secure. It says what each part does and where its protection stops. The long version is [ta-architecture-reference.md](ta-architecture-reference.md). Settings are in [USAGE.md](../USAGE.md).

## The path of a change

```
agent  ->  staging copy  ->  OS sandbox  ->  MCP gateway  ->  draft review  ->  apply
```

1. **Staging copy.** `ta run` copies your project into `.ta/staging/`. The agent edits the copy, not your tree.
2. **OS sandbox.** Where it is on, the agent runs in a box: Seatbelt on macOS, the Linux sandbox on Linux, an AppContainer under a Job Object on Windows. The box limits where it can write, what it can read and what network it can reach. A solo `ta run` worker is **not** boxed unless you turn the sandbox on. Chat, chief-of-staff and team-role sessions are boxed by default. If part of the box is missing, your posture decides whether the launch goes on or is refused.
3. **Gateway.** The agent reaches TA only through the MCP gateway. A sandboxed agent cannot read `.ta/`, so `ta run` starts the gateway outside the box and the agent connects with `ta mcp-bridge` over a private socket (a named pipe on Windows).
4. **Draft review.** Changes become a draft. Over MCP, a submitted draft is left `pending_human_review` unless your auto-approve policy accepts it (and its sandboxed test check passes). Nothing reaches your project until a person approves and applies it.
5. **Apply.** `ta draft apply` copies the approved changes into your project.

## Where credentials live

- **Vault and broker.** Service credentials are in an age-encrypted vault (`.ta/credentials.json`). TA refuses a file that is not age ciphertext. The vault key is in the OS keychain, or in a 0600 file in the per-user state directory. The broker hands out scoped, short-lived credentials to the git helper, the `gh` wrapper and connectors, so the agent does not read the key.
- **Custody file.** `ta credentials custody file|keychain` chooses keychain or file custody for TA's secrets. The choice is a file named `custody` in the per-user state directory (`~/.config/ta/human/` by default).
- **Human credential.** `ta login` mints a secret kept in the keychain or a 0600 file in the same state directory. The daemon keeps only its SHA-256 digest.
- **Not in the project.** Keys and tokens inside `.ta/` from older installs are refused. `ta doctor --fix` moves them.

## Who can approve

- A person, in a terminal, with `ta draft approve <id>`. Or in the Studio, or from the Wayfinder attention queue.
- When the CLI sees an agent context, it refuses approve, deny and apply unless the human credential is present. That detection is advisory: an agent can hide the markers it looks for.
- The same check now guards the commands that change who or what is trusted: `ta credentials add|update|revoke|grant`, `ta agent-login approve-overrides` (when it approves), `ta outcome-key rotate|promote|revoke`, `ta audit ledger gc`, and `ta chat-read machine set` when it widens what a chat session may read. Narrowing the chat read lists does not need a person. A refused command changes nothing. This stops a sandboxed or headless agent that has no human credential. It is a speed bump against a process that runs as your OS user, not a wall.
- Daemon routes that change state need the human credential, or a Write/Admin bearer token from a non-loopback caller. A relay (service-account) token is never enough on its own.
- The MCP tool `ta_draft` has only `build`, `submit`, `status` and `list`. An agent cannot approve through MCP. `channels.review` is ignored by the MCP server.

## Gates and their sandbox

`[verify]` commands and `[[required_checks]]` run agent-written code, so they run inside the OS sandbox, with no network unless you list `allow_hosts`. If the sandbox cannot be used, the gate is refused, not skipped. See "Gates run in the sandbox" in USAGE.

## Wayfinder and the Virtual Team: relay, not authority

Wayfinder and the Virtual Team poller pass requests and signed human assertions to the TA daemon. They cannot approve by themselves. The daemon checks a signed assertion at one route only, `POST /api/attention/{id}/act`. A relay token alone is refused there. The signing key does not live on this machine.

## Known limits

- **Review depth.** Only 8 crates (credentials, audit, policy, mediation, gateway, workspace, runtime launch paths) had the model-assisted review described in `PLAN.md`. No person has reviewed the resulting code changes.
- **CI coverage.** Sandbox paths were run on one GitHub-hosted Windows runner and one Ubuntu runner (an x86_64 container job). They were not run on a bare-metal Linux kernel or on aarch64 Linux outside a Docker VM. The Windows job runs only on a push to `main`, a manual dispatch or a pull request labelled `full-ci`.
- **Windows.** The Windows gateway and egress pipes, the protected-path list and the PowerShell fix are compile-checked and unit-tested only. No test runs an MCP session through the Windows pipe.
- **Unsandboxed gates.** Smoke cases and pre-draft gates are sandboxed. Only the gates that run after you approve (apply-time and release-set), hooks and build adapters run directly on your machine. The apply-time and release-set gates run agent-written code with your full access.
- **Same-user agents.** While an agent runs as your OS user and is not boxed, the human credential is "a speed bump, not a wall": an agent that reads the 0600 file, or that you talk into a keychain prompt, can present it.
- **Policy not wired in.** The gateway treats a "require approval" decision as allow. Several `policy.yaml` controls are therefore not enforced yet. Use draft review and the `ta_external_action` review policy instead (see USAGE, "Unified Policy Config").
