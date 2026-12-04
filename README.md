# whity-agent

Whity's desktop companion. It finds the AI tools on your computer (Claude Code, Codex CLI, Cursor, VS Code, Gemini CLI and others), connects them to your Whity workspace over MCP, and lets you chat with Whity.

Where it is going: [ADR 0001, Whity Desktop foundations](docs/adr/0001-whity-desktop-foundations.md). Design: [Agent personas, presets and whity-agent](https://github.com/whity-org/whity-core/blob/develop/docs/design/AGENT-PERSONAS-AND-WHITY-AGENT.md) in whity-core, part B. Tasks: WHIT-822 to WHIT-824 (Taskaat, section "Agents").

## What works today

- **Sign in to a workspace.** Type its address (`app.whity.dev`). The app reads the workspace's Protected Resource Metadata, finds its authorization server (Whity ID), uses whity-agent's published client document at Whity ID (`https://id.whity.dev/clients/whity-agent.json`), or registers once as a public client at another authorization server, and signs you in in your browser with OAuth 2.1 + PKCE and a one-time loopback redirect on `127.0.0.1`.
- **Tokens stay out of reach.** Every network call and token lives in Rust (`src-tauri/src`). The webview only sees the workspace's name and address. Refresh tokens go to the OS keychain (Windows Credential Manager, macOS Keychain, Linux Secret Service) and nowhere else; with no keychain, the sign-in lasts until the app closes.
- **Find and connect your AI tools.** Claude Code, Codex CLI, Gemini CLI, VS Code, Cursor, Windsurf and Claude Desktop are found by looking at PATH and their config files only, never by running them. Connecting shows exactly what will happen first (the tool's own command, or the file before and after) and does nothing until you confirm. Tools get the workspace's URL and sign in themselves; no token is ever written. File edits touch only our entry, refuse a file that changed since you reviewed it or isn't plain JSON, keep a backup, write atomically, and can be undone (`src-tauri/src/tools.rs`, `config_writer.rs`, `linking.rs`). The tool list mirrors `local` in whity-core's `@whity/features/mcp`.
- English and Arabic (right to left), light and dark, with Whity's design tokens.

- **A local bridge for tools that can't sign in themselves.** Windsurf and Claude Desktop run `whity-agent mcp --connection <id>`, a stdio MCP server that relays to your workspace. Their config holds that command and nothing secret; the sign-in stays in the keychain (`src-tauri/src/bridge.rs`).

- **Chat with your workspace.** Through an agent you already have, with your own account: Claude Code, Codex or Antigravity, each started through its official Agent Client Protocol adapter, with Whity's tools attached and nothing else of this computer meant for it (`src-tauri/src/agents.rs`, `crates/acp`). The agent asks before using one of Whity's tools and the person answers in the chat; anything else it wants to run here is refused on the spot. The conversation lives while the window does; threads with history come next.

- **Act as one of your agents.** Agents you've granted appear under their workspace. Signing in as one adds a connection to `/mcp/agents/<slug>`, which the chat and the tools can use in place of you. The server enforces that agent's grant.

- **In the tray.** One copy runs at a time, closing the window keeps it running, and starting at login is your choice. A `whity-agent://connect?instance=<address>` link only fills in the address (`src-tauri/src/desktop.rs`).
- **Installers and signed updates.** See [install notes, in English and Arabic](docs/INSTALL.md). OS code signing is off for now; updates are always minisign-signed against the key in `src-tauri/updater.pub`, whichever way they arrive: a connected workspace's core is asked first (`GET /api/v1/desktop-app-updates/latest` with the device token, for this computer's channel), so an operator decides which version their computers run and when; Whity's own `latest.json` on GitHub Releases answers when no workspace offers anything. Each computer follows the stable channel or the beta one (Hardware tab). Releases are built as drafts by `.github/workflows/release.yml` and a person publishes them (`src-tauri/src/updates.rs`, ADR 0001 decisions 2b and 6).

## This computer's plugins

Once connected, the computer runs the same plugins as the workspace
(`src-tauri/src/plugins.rs`, ADR 0001 decisions 2b, 3a and 4): with the device
token it reads which plugins the workspace has on and their packaged releases
(core's `GET /api/v1/plugins` and `/api/v1/desktop-plugins`, WHIT-1420), applies
the signed revocation list the instance accepted, and `crates/plugins`
installs, updates or removes to match, verifying every package's attestation
against the keys pinned in the app first. With no key pinned nothing installs
and the row says so. Runs after connecting, at every start, and on Sync
plugins; the PHP host reloads when anything changed.

## Threads with history

Every conversation is a thread kept on this computer (`crates/threads`, ADR
0002 decision 3): each prompt and each agent event is a numbered record in a
SQLite file beside the app's data, so nothing is summarised away and a
thread can be taken up again (the agent resumes its own session through
`session/load` when it can, and the replayed history is shown but not
written twice). The list is an inbox: running, waiting for the person, idle
or settled; pinned first; a snoozed thread hides until its time; settled
threads leave a week later. Search is full text over what was said, and a
thread exports as plain text. The commands exist; the thread list in the
window is the next step.

## Agents through one protocol

Agents speak the Agent Client Protocol (ADR 0002, decision 1): `crates/acp`,
on Zed's official `agent-client-protocol` library, launches an agent's ACP
adapter as a subprocess (Claude Code through `claude-agent-acp`, Codex through
`codex-acp`, Antigravity through `agy acp`, any registry agent after them),
hands it Whity's MCP server and nothing else at `session/new`, and turns what
comes back into events the app shows: the agent's words and thinking, tool
calls and their updates, plans, and a permission request that waits for the
person's answer. Prompts, cancel and the answer go back in as commands. The
agent's own sign-in and bill stay its own. Tested in process against a fake
agent over the library's channel transport (`crates/acp/tests/session.rs`).
The app starts the three agents through it (`src-tauri/src/agents.rs`): the
adapter already on PATH is preferred, `npx` is the fallback for the two npm
adapters, and the catalogue says what to install when neither is there. The
ACP registry (`cdn.agentclientprotocol.com`) is cached once a day and its
`npx` and `uvx` entries can be started too; binary entries are listed with
their address for the person to install. Each session runs in an empty
folder of its own, and a permission request for anything but a Whity tool is
refused on the spot and said so in the thread; the per-agent, per-tool
Off / Ask first / Allowed screen is a later step.

## Plugin data in two places

A plugin that names its syncable resources (SDK 1.173,
`Contribute\PluginSyncResourcesInterface`) keeps that data on this computer and in
the workspace, and the app carries changes both ways (`crates/sync`,
`src-tauri/src/sync.rs`, ADR 0001 decision 4). The PHP host lists what the
loaded plugins declare at `GET /__whity/sync-resources`; the relay reads each
end's changes feed and writes the other end through the SDK's sync wire
contract, with that end's last-known version as the base, so a row both ends
changed is refused and parked with both versions for a person. Nothing is
overwritten and there is no last-write-wins. The relay runs after the plugin
sync at start and every ten minutes, and on Sync now; its own memory (what
each end has for a row, where each feed was read up to, the parked rows) is one
SQLite file per workspace beside the PHP data. A parked row is settled by a
person from the device row (Review): both ends live, each differing field
takes this computer's value, the workspace's or one written there, and the
merged row goes to both ends with the parked versions as bases, so a change
made meanwhile parks it again instead of being overwritten; one end deleted it,
the person deletes it in both places or keeps the changed row as a new record
(`crates/sync/src/resolve.rs`, `src/conflict-card.tsx`).

## This computer as a device

A Whity ID sign-in opens the workspace's MCP endpoint and nothing else. For
core's REST (sync, the plugin catalogue, core-served updates) the app enrols
the computer as a device (`src-tauri/src/device.rs`; [ADR 0001](docs/adr/0001-whity-desktop-foundations.md),
decision 5; whity-core WHIT-1406): "Connect this computer" runs core's native
sign-in, in which the browser signs you in through the workspace's identity
provider and core sends a one-time code back to a loopback listener here; the
code and the PKCE verifier become a token-mode session, which enrols the
device. The device credential goes to the OS keychain and nowhere else;
`state.json` keeps the device's id and the last online sign-in for the offline
lock (`auth.desktop_login_max_hours`). A short-lived access token is fetched
from the credential when something needs it and kept in memory. Disconnect
revokes the device in the workspace and forgets the credential.

## The PHP runtime

The FrankenPHP binaries come from Whity's own mirror, the `frankenphp-v1.14.0`
release of this repository, not from upstream's release directly: upstream
replaces its assets under the same tag from time to time, which moved the
pinned digests three times in two days. Each mirrored file was checked
against upstream's digest and its GitHub build attestation before upload, and
the release notes carry the upstream address and SHA-256 of each one;
`scripts/setup-php-runtime.mjs` still refuses any byte that does not match.

Whity plugins are PHP. The app ships [FrankenPHP](https://frankenphp.dev) and
runs them on the device, in a child process Rust starts and supervises
(`crates/php-host`), serving the offline host in `php-host/` ([ADR 0001](docs/adr/0001-whity-desktop-foundations.md),
decision 2a). PHP runs under a sandbox ini the app writes at every start:
`open_basedir` covers the host's own code and its data directory only,
process and socket functions are disabled, and URL streams are off. The
window reaches plugin routes only through `php_request`, on loopback.

Before the first `npm run tauri dev` or `build`:

```bash
npm run php:setup
```

fetches the pinned release for this computer (Windows x64, Linux x64 or macOS
arm64; `--target <rust triple>` for a cross build) and checks it against the
digest GitHub publishes for the asset. CI does the same on all three and boots
the real runtime (`php-runtime` jobs); the release workflow bundles it into the
installers for the same three targets. The
plugin SDK is copied beside the host by `npm run dev` and `npm run build`
(`scripts/copy-sdk.mjs`): from `WHITY_CORE_DIR`, a sibling `../whity-core`
checkout, or whity-core's `develop` on GitHub. Without the runtime the app
still works and reports the PHP host as not installed.

To boot the real runtime in a test: `WHITY_PHP_HOST_SMOKE=1 cargo test -p whity-php-host -- --ignored`.

## Hardware for plugins

Printers, and later scanners, card readers and serial devices, are Rust
crates behind one `Driver` trait in `crates/drivers`, each a Cargo feature.
Plugin PHP reaches them through a loopback bridge: at boot the host asks for
one handle per loaded plugin, bound to the capabilities that plugin declares
with `getDesktopCapabilities()` (for example `['printer.print']`), and the
bridge refuses a call the plugin never declared or one the device has Off.
What each plugin may do is a device setting, Off / Ask first / Allowed per
capability (`hardware_settings`, `set_hardware_decision`), kept in
`hardware-policy.json` beside the PHP data; the floor is printing Allowed and
everything else Off. Ask first turns the call into a proposal: the bridge
answers `ask_first` with an id at once, the person approves or declines in
the app (`hardware_proposals`, `answer_hardware_proposal`), approval runs the
call, and the plugin asks for the outcome by id. A plugin reaches the bridge
only as itself: the host knows whose route or hook is running
([ADR 0001](docs/adr/0001-whity-desktop-foundations.md), 3a and 3b). `GET /__whity/native-bridge` on the host shows what each plugin declared.

End to end, with the real runtime and a fixture plugin:
`WHITY_PHP_HOST_SMOKE=1 cargo test -p whity-drivers --test e2e -- --ignored`.

## Signed plugins

Only signed plugins run on the device (`crates/plugins`). A package installs
when its bytes match the sha256 the workspace named and Whity's attestation
for exactly that hash verifies: the envelope `{key, payload, signature}` is
whity-core's (`src/Core/Plugin/Trust/PluginTrust.php`), Ed25519 over
`<format>
<payload>`, checked against public keys pinned in the crate. The
list is empty until the owner adds a key in a reviewed change; nothing at run
time can add a trust root, and there is no "allow unsigned" on the desktop. A
signed revocation list with a rising sequence number is accepted the same way,
and a `kill` entry removes the version. One envelope,
`crates/plugins/tests/fixtures/attestation-vector.json`, is signed once and
verified by this crate and by PHP's sodium with core's construction.

The source of packages is behind `PluginSource`. The Whity ID store that will
sign them does not exist yet, so no store endpoints are guessed here; the
reconcile of what is installed against what the workspace says lands with
device enrolment.

## Develop

You need Node 22, and Rust from `rust-toolchain.toml` (rustup installs it). On Linux, the Tauri system libraries and `libcups2-dev` for the printer driver (see `.github/workflows/ci.yml`).

```bash
npm install
npm run tauri dev
```

Checks, as CI runs them:

```bash
npm run typecheck && npm test
cargo fmt --all --check && cargo clippy --workspace --all-targets -- -D warnings && cargo test --workspace
```

CI also checks the `changelog.d` fragments with whity-core's changelog tool (see
`changelog.d/README.md`).

## Design tokens

Tokens and fonts come from `@whity/tokens` and components from `@whity/ui`, both on npm. Import a component by its own path (`@whity/ui/button`), so the app bundles only what it uses. Use tokens only, never raw colours.

Screens follow whity-core's `docs/design`. whity-agent's own screens have no design cards yet; they are on the brand team's list (WHIT-821).

## Changes

Add a fragment to `changelog.d/` with every PR (see its README).

## Licence

MIT.
