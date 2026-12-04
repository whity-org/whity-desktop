# ADR 0002: Whity Desktop as the agent workbench

Status: proposed, written 2026-12-04, waiting for the owner's answers (section
"Decisions for the owner"). Extends ADR 0001, whose nine build steps are all
merged. Nothing here is built until the owner answers.

## Context

The owner's words, 2026-12-04: "we want the desktop app ready with
auto-updates and connection ready to Claude Code, Codex, Antigravity... we
want it to connect to whity-core tools and have a T3-Code like interface with
chat management and history and tool calls and spaces for tool calls and
interactive UIs and systems... this version of Whity is paid."

What the app does today (ADR 0001, all merged): Whity ID sign-in, device
enrolment, the sandboxed PHP host for plugins, hardware through the native
bridge with Off / Ask first / Allowed, signed plugins reconciled from core,
plugin data relayed both ways with parked conflicts a person settles, updates
from the workspace first with Whity's feed as fallback, three-platform CI.
The chat (`src-tauri/src/chat.rs`) runs Claude Code or Codex headless with
Whity's MCP server attached through the stdio bridge, parses each tool's own
stream format, keeps one conversation per engine in memory, and shows text and
tool names in one panel. There is no history, no threads, no view of a tool
call beyond its name, and no way to approve anything inside the app.

What we learned from T3 Code (pingdotgg/t3code, MIT, trademarked name): one
server on the person's computer owns the threads, credentials and state, and
the desktop window, a browser tab and a phone are thin clients over one
authenticated connection; agents are driven through one protocol (ACP) with
the vendor's own transport as fallback; threads are an inbox (pinned, snoozed,
settled, a badge when an agent waits for an approval, typing while it waits
declines and redirects); checkpoints around each turn; honest usage figures.
T3 Code sells no tokens and leans on T3 Chat's refilling credit bucket; it is a
cockpit for coding agents on git repositories. Whity's agents act on business
records through Whity's tools, with approvals people in a clinic or a shop
understand. We borrow the shape, not the product, and we do not fork: a
TypeScript, Electron and Expo monorepo would replace the Rust and PHP runtime
we just finished, for a different product.

The agent world has settled on a protocol. The Agent Client Protocol (ACP,
agentclientprotocol.com, by Zed) is JSON-RPC over stdio between a client and
an agent subprocess: `initialize`, `session/new` with the MCP servers the
agent should connect to, `session/prompt`, `session/update` notifications
carrying message chunks, tool calls and their updates, plans and mode changes,
`session/request_permission` from the agent to the client, `session/cancel`.
Version 1 is stable; version 2 is in preview since 2026-11-20 and agents serve
both. Claude Code has an official adapter (`@agentclientprotocol/claude-agent-acp`,
Apache 2.0, on the Claude Agent SDK, needs Claude Code 2.1.328 or newer),
Codex has one (`@agentclientprotocol/codex-acp`, Apache 2.0, on the Codex App
Server), and Antigravity's CLI exposes one (`agy acp`). A registry
(`cdn.agentclientprotocol.com/registry/v1/latest/registry.json`) lists about
sixty agents with how to install each. Every adapter accepts client-provided
MCP servers and raises permission requests.

whity-core has the other half: the MCP server with toolsets, `search_operations`
and `call_operation`, token toolsets, agent personas and presets with scope
grants, proposals a person approves in the Inbox, and `init_session`
(`docs/design/MCP-TOOL-SURFACE.md`, `AGENT-PERSONAS-AND-WHITY-AGENT.md`). The
A2UI evaluation (`docs/design/38-a2ui-evaluation.md`, WHIT-1378) recommends a
pilot, not adoption, with the host always drawing the proposal frame and no
agent HTML; its five owner questions are still open.

## Decisions

### 1. Agents speak ACP; Whity's tools reach them as an MCP server

Options: (A) keep driving each tool's own CLI and parsing its own stream, as
today; (B) ACP as the one protocol, through the official adapters, with the
registry for discovery; (C) each vendor's SDK.

Recommend B. One `crates/acp` client (no Tauri) talks JSON-RPC over stdio to
any ACP agent: Claude Code through `claude-agent-acp`, Codex through
`codex-acp`, Antigravity through `agy acp`, and any registry agent after that
with no code change. The stdio bridge that already exposes Whity's MCP server
is what `session/new` hands the agent in `mcpServers`, so the model gets
Whity's tools and nothing else, exactly as today: no files, no shell, none of
the person's other servers. The agent's own sign-in and bill stay its own.
`chat.rs`'s two parsers go. What ACP v1 does not carry (queueing a follow-up
while a turn runs, steering) the client does itself, as T3 Code does.

Rejected: A, because every new agent is a new parser and a new breakage when
a vendor changes its stream; C, because it ties us to three SDKs in three
languages for what one protocol covers.

### 2. One local server, thin clients

The Rust side already holds everything that matters: tokens, the PHP host,
the relay, the hardware policy. It becomes an explicit local server: one
authenticated API on loopback (JSON-RPC over a WebSocket, a per-install secret
in the keychain, the window gets it through Tauri and never shows it) that
owns agents, threads, approvals and the workspace connection. The Tauri window
is its first client, through the same message shapes the API speaks; Tauri
commands become thin wrappers. A browser tab on the same computer and, later,
a phone through a Whity tunnel are the next clients, with no change to the
server. Tokens still never leave Rust.

Rejected: window-only Tauri commands for ever (a phone or a second screen
would mean a second implementation of every command); a cloud-hosted server
(the agents, the files and the PHP host are on the computer).

### 3. Threads with history, kept as an inbox

A `crates/threads` store (SQLite, no Tauri): every ACP `session/update`, every
prompt, permission request and answer is an event; a thread's view is built
from its events, so nothing is lost and "edit from here" is possible later. A
thread belongs to one workspace and runs as the person or as one of their
agents, with the engine's own session id kept to resume. The list is an inbox:
pinned, waiting (an agent asked something), running, settled; settled threads
leave the list after seven days. Search over history. Export as a file.
Nothing of a thread leaves the computer except what the agent sends its model.

### 4. Tool calls have a card and a space; surfaces are drawn by the host

In a thread each tool call is a card: the tool, what it was asked, its state,
its result in words. The right-hand space shows the selected call in full and
the surface that fits it: a Whity record, a table, a list to pick from, a
proposal with its dry-run diff and Approve / Decline. These renderers are
Whity's own, keyed on the operation, built from `@whity/ui` and the block
renderers that already exist; an agent never supplies HTML or layout. When
core's A2UI pilot gets its go, agent-filled surfaces arrive inside the same
host frame under rules AU.1 to AU.8, and the space is where they appear.
Agent output is marked as the agent's and dashed until a person accepts it,
as the design register says.

Rejected: agent HTML in a sandboxed frame (the A2UI evaluation rules it out,
rule 7); a free-form canvas.

### 5. Permissions: the same three words, never "full access" by default

ACP's `session/request_permission` is answered by Whity's Off / Ask first /
Allowed per agent and tool, the words the hardware screen already uses, kept
on this device beside the hardware policy. Reads start Allowed, writes Ask
first, destructive operations Off until the person turns them on. Whity-side
proposals stay enforced by the server whatever the device says; the device
setting only decides whether the agent may even ask. A person typing while an
agent waits declines the request and redirects it. There is no "full access"
preset.

### 6. Subscriptions become power in two steps

Step one, free: bring your own agent. The person's Claude Code, Codex or
Antigravity sign-in does the model work; Whity Desktop adds Whity's tools, the
threads, the approvals and the surfaces. This is decision 1 and costs Whity
nothing per message.

Step two, paid: a Whity-provided assistant for people who have no agent
subscription. It is the same Claude Code adapter pointed at a Whity model
gateway, with a key Whity ID issues against the person's plan; the gateway
meters a refilling bucket of credits per plan (T3 Chat's four-hour bucket is a
good shape) and shows usage as plain estimates. This is where "this version of
Whity is paid" lands, and it fits the 2026-11-21 business model as paid
*volume*: tokens are volume. It needs work in Whity ID (the key and the
entitlement), in Whity Pay (the plan), and a gateway service; none of that is
in this repository and it gets its own design once the owner says go. Two
things to check first with Bader: the model providers' terms on resale through
a gateway, and the price per plan.

Rejected: Whity paying for every person's agent from day one (no metering, no
plan, no way to know the cost); a Whity-trained model (not a thing we build).

### 7. Phone and remote come after the server exists

Decision 2 makes them possible; this ADR does not build them. A Whity Connect
tunnel per device, paid, is the natural shape and the one T3 Code validated.
It gets its own ADR when the local server has shipped.

### 8. Updates and keys are unchanged

ADR 0001 decisions 2b and 6 stand. Releases wait on the owner's three items:
the release key in `src-tauri/updater.pub`, the plugin trust key, and the
code-signing certificates.

## Consequences

- `chat.rs` and its two stream parsers are replaced by the ACP client; the
  stdio bridge stays as the MCP server the agents are handed.
- Three new crates without Tauri: `acp`, `threads`, `api`. The app grows a
  local server; the window keeps working through it.
- The design register gains rows for threads, tool-call cards and spaces,
  the permission defaults and the agent label, put to the owner with this ADR.
- The paid assistant is a cross-repository piece (Whity ID, Whity Pay, a
  gateway) and is decided separately after step one ships.
- T3 Code's code may be read and small pieces borrowed under MIT with
  attribution; its name and look are not used.

## Decisions for the owner

1. ACP as the only agent protocol, dropping the per-tool parsers? (Decision 1)
2. Day one agents: Claude Code, Codex and Antigravity through their ACP
   adapters, every other registry agent on demand? (Decision 1)
3. The local server with the window as first client now, so a browser tab and
   a phone can follow without a second implementation? (Decision 2)
4. Permission defaults: reads Allowed, writes Ask first, destructive Off, and
   no "full access" preset? (Decision 5)
5. Tool surfaces drawn only by Whity's renderers for now, with agent-filled
   surfaces following core's A2UI pilot? (Decision 4)
6. Go ahead with the paid assistant's design (gateway, Whity ID key, plan)
   as a separate piece, after step one? (Decision 6)

## Build plan: small PRs, in order

1. This ADR.
2. `crates/acp`: the ACP client over stdio (initialize, session/new with MCP
   servers, prompt, cancel, updates, permission requests), v1 with v2
   negotiation, tested against a fake agent.
3. Agent discovery and launch: Claude Code, Codex and Antigravity through
   their adapters, the registry cached for the rest, "install" guidance when
   one is missing; `chat.rs` retired.
4. `crates/threads`: the event store, thread states, resume, search, export.
5. `crates/api`: the local server on loopback with the keychain secret; the
   window's commands become wrappers.
6. The thread list and thread view: message and tool-call cards, composer
   with queue and steer, keyboard, English and Arabic.
7. The space: tool-call detail and the first renderers (record, table, pick
   list, proposal with Approve / Decline).
8. Permissions per agent and tool, Off / Ask first / Allowed, beside the
   hardware screen.
9. Usage and cost estimates per thread, as plain words.
10. The paid assistant: separate design, then its own PRs here and in Whity
    ID and Whity Pay.
