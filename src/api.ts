import { invoke } from "@tauri-apps/api/core"
import { listen } from "@tauri-apps/api/event"

/**
 * The webview's whole view of the native side. Tokens never cross this line:
 * signing in, refreshing and keychain storage all happen in Rust
 * (src-tauri/src), and what comes back is only what the screen shows.
 */
export interface Connection {
  id: string
  /** The workspace's MCP endpoint, for example https://app.whity.dev/mcp. */
  resource: string
  /** The workspace's own name for itself (its resource_name), when it gives one. */
  name: string | null
  /** The authorization server that signed the person in, for example https://id.whity.dev. */
  issuer: string
  /** Whether the sign-in is kept in the OS keychain, or lasts until the app closes. */
  persisted: boolean
  /** The workspace agent this sign-in acts as, or null for the person themselves. */
  agent: string | null
}

/** Error codes the native side answers with; anything else is a free-text reason. */
export type SignInError = "invalid_address" | "no_sign_in" | "cancelled" | "timed_out" | "keychain"

export const listConnections = () => invoke<Connection[]>("list_connections")
export const signIn = (address: string) => invoke<Connection>("sign_in", { address })
export const signOut = (id: string) => invoke<void>("sign_out", { id })

/** How a tool is connected: its own add command, a URL-only config entry, or (later) the bridge. */
export type Method = "command" | "file" | "bridge"

export interface Tool {
  id: string
  name: string
  method: Method
  /** Where its executable was found on PATH. */
  binary: string | null
  config: string | null
  installed: boolean
  /** Ids of the workspaces whity-agent connected it to. */
  connections: string[]
}

/** What connecting will do, shown to the person before anything happens. */
export type Proposal =
  | { kind: "command"; argv: string[]; server: string }
  | { kind: "file"; server: string; plan: { path: string; before: string; after: string; beforeHash: string } }
  | { kind: "nothing"; server: string }

export const listTools = () => invoke<Tool[]>("list_tools")
export const planConnect = (tool: string, connection: string) => invoke<Proposal>("plan_connect", { tool, connection })
export const connectTool = (tool: string, connection: string, approvedHash: string | null) =>
  invoke<void>("connect_tool", { tool, connection, approvedHash })
export const disconnectTool = (tool: string, connection: string) => invoke<void>("disconnect_tool", { tool, connection })
export const restoreTool = (tool: string, connection: string) => invoke<void>("restore_tool", { tool, connection })

/** An agent this computer knows: one of the three built in, or a registry entry. */
export interface AgentInfo {
  id: string
  name: string
  /** Whether this computer can start it now. */
  available: boolean
  /** How it would start, in words, when available. */
  via: string | null
  /** What to install when it is not available: a command or an address. */
  install: string | null
  source: "known" | "registry"
}

export interface PermissionOption {
  id: string
  name: string
  kind: "allow_once" | "allow_always" | "reject_once" | "reject_always" | "other"
}

export type ToolContent =
  | { kind: "text"; text: string }
  | { kind: "diff"; path: string; oldText: string | null; newText: string }
  | { kind: "other" }

/** What an agent session says, as Rust relays it (crates/acp), plus this app's own notices. */
export type AgentEvent =
  | { kind: "ready"; sessionId: string; agent: string | null; resumed: boolean }
  | { kind: "needsSignIn"; methods: string[] }
  | { kind: "text"; text: string }
  | { kind: "thought"; text: string }
  | { kind: "toolCall"; id: string; title: string; toolKind: string; status: string; name: string | null; input: unknown }
  | { kind: "toolCallUpdate"; id: string; status: string | null; title: string | null; content: ToolContent[]; output: unknown }
  | { kind: "plan"; entries: { content: string; status: string }[] }
  | { kind: "mode"; mode: string }
  | { kind: "permission"; requestId: number; toolCallId: string; title: string | null; toolKind: string | null; input: unknown; options: PermissionOption[] }
  | { kind: "stopped"; reason: string }
  | { kind: "failed"; message: string }
  | { kind: "closed" }
  | { kind: "refused"; toolCallId: string; title: string | null }

export interface AgentEnvelope {
  session: string
  event: AgentEvent
}

export const listAgents = () => invoke<AgentInfo[]>("list_agents")
/** A live session and the thread it writes to. */
export interface Started {
  session: string
  thread: string
}

export const startAgentSession = (agent: string, connection: string, thread: string | null = null) =>
  invoke<Started>("start_agent_session", { agent, connection, thread })
export const agentPrompt = (session: string, text: string) => invoke<void>("agent_prompt", { session, text })
export const agentCancel = (session: string) => invoke<void>("agent_cancel", { session })
export const agentAnswer = (session: string, requestId: number, optionId: string | null) =>
  invoke<void>("agent_answer", { session, requestId, optionId })
export const closeAgentSession = (session: string) => invoke<void>("close_agent_session", { session })
/** Every session's events; the caller keeps the ones for its session. Returns the unlisten function. */
export const onAgentEvent = (handler: (envelope: AgentEnvelope) => void) => listen<AgentEnvelope>("agent:event", (e) => handler(e.payload))

/** A conversation kept on this computer (ADR 0002, decision 3). */
export interface Thread {
  id: string
  connection: string
  agent: string
  title: string
  state: "running" | "waiting" | "idle" | "settled"
  pinned: boolean
  snoozedUntil: number | null
  createdAt: number
  updatedAt: number
  settledAt: number | null
  agentSession: string | null
  lastText: string | null
}

/** One record of a thread: a prompt (`kind: "prompt"`, `body.text`) or an agent event. */
export interface ThreadRecord {
  seq: number
  at: number
  kind: string
  body: unknown
}

export interface ThreadHit {
  thread: Thread
  snippet: string
}

export const listThreads = (all = false) => invoke<Thread[]>("list_threads", { all })
export const threadRecords = (thread: string, after = 0) => invoke<ThreadRecord[]>("thread_records", { thread, after })
export const pinThread = (thread: string, pinned: boolean) => invoke<void>("pin_thread", { thread, pinned })
export const snoozeThread = (thread: string, until: number | null) => invoke<void>("snooze_thread", { thread, until })
export const settleThread = (thread: string) => invoke<void>("settle_thread", { thread })
export const reopenThread = (thread: string) => invoke<void>("reopen_thread", { thread })
export const renameThread = (thread: string, title: string) => invoke<void>("rename_thread", { thread, title })
export const searchThreads = (query: string) => invoke<ThreadHit[]>("search_threads", { query })
export const exportThread = (thread: string) => invoke<string>("export_thread", { thread })
export const deleteThread = (thread: string) => invoke<void>("delete_thread", { thread })

export const openApprovals = (connection: string) => invoke<void>("open_approvals", { connection })

/** An agent the person has granted in a workspace. */
export interface GrantedAgent {
  slug: string
  name: string
  role: string
}

export const listGrantedAgents = (connection: string, language: string) =>
  invoke<GrantedAgent[]>("list_granted_agents", { connection, language })
export const signInAgent = (connection: string, slug: string) => invoke<Connection>("sign_in_agent", { connection, slug })

/** How a sign-in is named on screen: the workspace, or the agent in it. */
export const connectionName = (connection: Connection) => connection.name ?? new URL(connection.resource).host

/** Downloads a newer version if there is one, and answers its version when it's ready. */
/** An update downloaded and waiting: its version and who offered it. */
export interface UpdateFound {
  version: string
  /** `workspace` when a workspace's core offered it, `whity` for Whity's own feed. */
  source: "workspace" | "whity"
}

/** The release channel this device follows. */
export type UpdateChannel = "stable" | "beta"

export const checkForUpdate = () => invoke<UpdateFound | null>("check_for_update")
export const installUpdate = () => invoke<void>("install_update")
export const getUpdateChannel = () => invoke<UpdateChannel>("get_update_channel")
export const setUpdateChannel = (channel: UpdateChannel) => invoke<void>("set_update_channel", { channel })

/** A workspace address a `whity-agent://` link brought. It only fills in the form. */
export const takeConnectLink = () => invoke<string | null>("take_connect_link")
export const setTrayLabels = (open: string, quit: string) => invoke<void>("set_tray_labels", { open, quit })
export const getStartAtLogin = () => invoke<boolean>("get_start_at_login")
export const setStartAtLogin = (enabled: boolean) => invoke<void>("set_start_at_login", { enabled })

/** What the PHP runtime inside the app is doing (crates/php-host). */
export type PhpStatus =
  | { state: "notInstalled" }
  | { state: "starting" }
  | { state: "ready"; port: number }
  | { state: "crashed"; message: string }
  | { state: "restarting"; attempt: number }
  | { state: "reloading" }
  | { state: "failed"; message: string }

export const phpHostStatus = () => invoke<PhpStatus>("php_host_status")

export interface PhpResponse {
  status: number
  body: unknown
}

/** One request to a plugin route on the PHP host. Fails with "php-host-not-ready" while it starts. */
export const phpRequest = (method: string, path: string, body?: unknown) =>
  invoke<PhpResponse>("php_request", { method, path, body })

/** Off / Ask first / Allowed, Whity's three words for what an agent or a plugin may do. */
export type Decision = "off" | "ask_first" | "allowed"

/** One plugin's declared capability and what this device allows for it. */
export interface HardwareSetting {
  plugin: string
  capability: string
  decision: Decision
  /** True when nothing was set and the decision is the floor (printing allowed, the rest off). */
  isDefault: boolean
}

export const hardwareSettings = () => invoke<HardwareSetting[]>("hardware_settings")
/** `decision` null goes back to the floor. */
export const setHardwareDecision = (plugin: string, capability: string, decision: Decision | null) =>
  invoke<HardwareSetting[]>("set_hardware_decision", { plugin, capability, decision })

export type ProposalOutcome =
  | { state: "waiting" }
  | { state: "done"; result: unknown }
  | { state: "failed"; error: { code: string; message: string } }
  | { state: "declined" }
  | { state: "expired" }

/** A hardware call a plugin asked for under "Ask first", waiting for the person or answered. */
export interface HardwareProposal {
  id: string
  plugin: string
  capability: string
  args: unknown
  /** Seconds since the Unix epoch. */
  createdAt: number
  outcome: ProposalOutcome
}

/** Arrives as the `hardware:proposal` event too, when a proposal opens or is answered. */
export type HardwareProposalEvent =
  | { kind: "opened"; proposal: HardwareProposal }
  | { kind: "answered"; proposal: HardwareProposal }

export const hardwareProposals = () => invoke<HardwareProposal[]>("hardware_proposals")
export const answerHardwareProposal = (id: string, approve: boolean) =>
  invoke<HardwareProposal>("answer_hardware_proposal", { id, approve })

/** A sign-in provider the workspace's core offers. */
export interface SignInProvider {
  provider_key: string
  display_name: string
}

/** This computer as a device of a workspace's core. The credential stays in Rust and the keychain. */
export interface Device {
  connection: string
  id: number
  name: string
  email: string | null
  tenantId: number | null
  /** Unix seconds of the last sign-in that reached core. */
  lastOnlineAuthAt: number
  /** True when too long has passed since that sign-in; core must be reached again. */
  locked: boolean
  lockReason: string | null
  secondsRemaining: number | null
}

export interface Membership {
  tenantId: number
  name: string | null
}

export type Enrolment = { outcome: "enrolled"; device: Device } | { outcome: "chooseWorkspace"; memberships: Membership[] }

export const listSignInProviders = (connection: string) => invoke<SignInProvider[]>("list_sign_in_providers", { connection })
/** Signs in through the workspace's identity provider in the browser and enrols this computer. */
export const enrolDevice = (connection: string, provider: string) => invoke<Enrolment>("enrol_device", { connection, provider })
export const chooseDeviceWorkspace = (connection: string, tenantId: number) =>
  invoke<Device>("choose_device_workspace", { connection, tenantId })
export const listDevices = () => invoke<Device[]>("list_devices")
export const deviceStatus = (connection: string) => invoke<Device | null>("device_status", { connection })
export const forgetDevice = (connection: string) => invoke<void>("forget_device", { connection })

/** What the last plugin sync did for a workspace: what came in, what failed and why. */
export interface PluginSyncReport {
  connection: string
  /** Seconds since the Unix epoch. */
  at: number
  installed: number
  changed: string[]
  failed: { name: string; version: string; reason: string }[]
  /** Set when the sync itself could not run. */
  error: string | null
}

export const syncPlugins = (connection: string) => invoke<PluginSyncReport>("sync_plugins", { connection })
export const pluginSyncStatus = (connection: string) => invoke<PluginSyncReport | null>("plugin_sync_status", { connection })

/** What the last relay of plugin data between this computer and the workspace did. */
export interface DataSyncReport {
  connection: string
  /** Seconds since the Unix epoch. */
  at: number
  /** Resources the plugins here keep in two places. */
  resources: number
  /** Rows carried to the other end this time. */
  relayed: number
  /** Rows waiting for a person because both ends changed them. */
  parked: number
  failures: string[]
  error: string | null
}

export const syncData = (connection: string) => invoke<DataSyncReport>("sync_data", { connection })
export const dataSyncStatus = (connection: string) => invoke<DataSyncReport | null>("data_sync_status", { connection })

/** One field a parked row has differently on each end. */
export interface SyncConflictField {
  name: string
  local: unknown
  remote: unknown
}

/** A row both this computer and the workspace changed, waiting for a person. */
export interface SyncConflict {
  /** The resource path as the plugin registered it. */
  resource: string
  clientUuid: string
  /** Seconds since the Unix epoch. */
  detectedAt: number
  title: string | null
  localDeleted: boolean
  remoteDeleted: boolean
  fields: SyncConflictField[]
}

/** What the person decided for a parked row. */
export type SyncChoice = { kind: "fields"; fields: Record<string, unknown> } | { kind: "delete_both" } | { kind: "keep_as_new" }

export const listSyncConflicts = (connection: string) => invoke<SyncConflict[]>("list_sync_conflicts", { connection })
export const resolveSyncConflict = (connection: string, resource: string, clientUuid: string, choice: SyncChoice) =>
  invoke<"done" | "changed_again">("resolve_sync_conflict", { connection, resource, clientUuid, choice })
