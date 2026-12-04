## whity-agent

- Decisions: `docs/adr/0001-whity-desktop-foundations.md` (base, PHP runtime, updates, sandbox, drivers, sync, sign-in, platforms) and `docs/adr/0002-agent-workbench.md` (ACP agents, local server, threads, tool-call spaces, permissions, the paid assistant). Design: whity-core `docs/design/AGENT-PERSONAS-AND-WHITY-AGENT.md`, part B. The decision register (`docs/design/00-decision-register.md` in whity-core) is the source of truth for visual and interaction decisions.
- Rust is a Cargo workspace: the app in `src-tauri`, engines in `crates/` with no Tauri dependency. The PHP host (`crates/php-host`, `php-host/`) runs plugins in a FrankenPHP child under the sandbox ini; PHP never gets shell, network streams or paths outside its data directory. Hardware is reached only through `crates/drivers` and its bridge, with a per-plugin handle bound to declared capabilities; never add a path from PHP to a device that skips it. Plugin packages install only with a verified Whity attestation (`crates/plugins`); trust keys are pinned in code, empty until the owner adds one, never fetched or configured.
- Tokens stay in Rust. The webview never receives an access or refresh token, and no command takes a file path from the webview.
- Secrets go to the OS keychain only (`src-tauri/src/store.rs`). No plaintext fallback, ever.
- Never write a bearer token into another tool's config file. A tool either signs in itself (URL only) or uses the stdio bridge.
- Every config edit to another tool: show the diff, ask, back up, write atomically, and keep a way back.
- Every visible string has English and Arabic (`src/i18n`); use logical CSS properties; numbers and addresses stay left to right.
- Design tokens only (`@whity/tokens`), components from `@whity/ui`, never raw colours or Tailwind palette classes. Noto Sans; no font weight 700. One filled main button per view.
- Every PR adds a `changelog.d` fragment, and its title starts with its WHIT ID.
