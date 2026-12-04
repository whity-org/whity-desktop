import { useEffect, useRef, useState, type FormEvent, type KeyboardEvent } from "react"
import { Button } from "@whity/ui/button"
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@whity/ui/select"
import { Textarea } from "@whity/ui/textarea"
import {
  agentAnswer,
  agentCancel,
  agentPrompt,
  closeAgentSession,
  connectionName,
  listAgents,
  onAgentEvent,
  openApprovals,
  startAgentSession,
  type AgentEvent,
  type AgentInfo,
  type Connection,
  type PermissionOption,
} from "./api"
import { useI18n } from "./i18n"

/** A line of the conversation. Whatever the agent wrote is shown as plain text, never as markup. */
export type Entry =
  | { role: "you"; text: string }
  | { role: "agent"; text: string }
  | { role: "thought"; text: string }
  | { role: "tool"; id: string; title: string; status: string; name: string | null }
  | { role: "permission"; requestId: number; title: string; options: PermissionOption[]; answered: string | null }
  | { role: "refused"; title: string }
  | { role: "signIn"; methods: string[] }
  | { role: "error"; text: string }
  | { role: "ended" }

/** Add one event from a running session: text grows the answer in progress, a tool call update changes its card. */
export function applyEvent(entries: Entry[], event: AgentEvent): Entry[] {
  const last = entries[entries.length - 1]
  switch (event.kind) {
    case "text":
      return last?.role === "agent"
        ? [...entries.slice(0, -1), { role: "agent", text: last.text + event.text }]
        : [...entries, { role: "agent", text: event.text }]
    case "thought":
      return last?.role === "thought"
        ? [...entries.slice(0, -1), { role: "thought", text: last.text + event.text }]
        : [...entries, { role: "thought", text: event.text }]
    case "toolCall":
      return [...entries, { role: "tool", id: event.id, title: event.title, status: event.status, name: event.name }]
    case "toolCallUpdate":
      return entries.map((entry) =>
        entry.role === "tool" && entry.id === event.id
          ? { ...entry, status: event.status ?? entry.status, title: event.title ?? entry.title }
          : entry,
      )
    case "permission":
      return [...entries, { role: "permission", requestId: event.requestId, title: event.title ?? event.toolCallId, options: event.options, answered: null }]
    case "refused":
      return [...entries, { role: "refused", title: event.title ?? event.toolCallId }]
    case "needsSignIn":
      return [...entries, { role: "signIn", methods: event.methods }]
    case "failed":
      return [...entries, { role: "error", text: event.message }]
    case "closed":
      return [...entries, { role: "ended" }]
    default:
      return entries
  }
}

/** Mark a permission line as answered, so its buttons go. */
export function answered(entries: Entry[], requestId: number, option: string): Entry[] {
  return entries.map((entry) => (entry.role === "permission" && entry.requestId === requestId ? { ...entry, answered: option } : entry))
}

function usable(connection: Connection) {
  return connection.persisted
}

/**
 * Chat with an agent about a workspace (ADR 0002, decision 1). The agent runs
 * in Rust through the Agent Client Protocol with Whity's tools and nothing
 * else; this screen sends words and shows what comes back, and asks the person
 * when the agent wants to use one of Whity's tools. Changes still wait for
 * approval in the workspace. Threads with history come with a later PR; this
 * conversation lives while the window does.
 */
export function ChatPanel({ connections }: { connections: Connection[] }) {
  const { t } = useI18n()
  const [agents, setAgents] = useState<AgentInfo[] | null>(null)
  const [agent, setAgent] = useState<string | null>(null)
  const [connection, setConnection] = useState<string | null>(null)
  const [session, setSession] = useState<string | null>(null)
  const [entries, setEntries] = useState<Entry[]>([])
  const [message, setMessage] = useState("")
  const [running, setRunning] = useState(false)
  const bottom = useRef<HTMLDivElement>(null)
  const sessionRef = useRef<string | null>(null)
  sessionRef.current = session

  useEffect(() => {
    listAgents().then(setAgents, () => setAgents([]))
  }, [])

  useEffect(() => {
    const stop = onAgentEvent(({ session: id, event }) => {
      if (id !== sessionRef.current) return
      setEntries((current) => applyEvent(current, event))
      if (event.kind === "stopped" || event.kind === "failed" || event.kind === "closed" || event.kind === "needsSignIn") setRunning(false)
      if (event.kind === "closed" || event.kind === "needsSignIn") setSession(null)
    })
    return () => {
      void stop.then((unlisten) => unlisten())
    }
  }, [])

  const workspaces = connections.filter(usable)
  const available = (agents ?? []).filter((a) => a.available)
  const chosenAgent = agent ?? available[0]?.id ?? null
  const chosenConnection = workspaces.some((c) => c.id === connection) ? connection : (workspaces[0]?.id ?? null)
  const agentName = agents?.find((a) => a.id === chosenAgent)?.name ?? ""

  useEffect(() => bottom.current?.scrollIntoView({ block: "nearest" }), [entries])

  const fail = (e: unknown) => setEntries((current) => [...current, { role: "error", text: String(e) }])

  const send = async (event?: FormEvent) => {
    event?.preventDefault()
    const text = message.trim()
    if (text === "" || running || chosenAgent === null || chosenConnection === null) return
    setMessage("")
    setRunning(true)
    setEntries((current) => [...current, { role: "you", text }])
    try {
      let id = session
      if (id === null) {
        const started = await startAgentSession(chosenAgent, chosenConnection)
        id = started.session
        setSession(id)
        sessionRef.current = id
      }
      await agentPrompt(id, text)
    } catch (e) {
      fail(e)
      setRunning(false)
    }
  }

  const onKey = (event: KeyboardEvent<HTMLTextAreaElement>) => {
    if (event.key === "Enter" && !event.shiftKey && !event.nativeEvent.isComposing) void send(event)
  }

  const startOver = async () => {
    if (session !== null) await closeAgentSession(session).catch(() => undefined)
    setSession(null)
    setRunning(false)
    setEntries([])
  }

  // Changing who answers or which workspace starts a new conversation.
  const change = (set: (value: string) => void) => (value: string) => {
    set(value)
    void startOver()
  }

  const answer = async (requestId: number, optionId: string | null) => {
    if (session === null) return
    setEntries((current) => answered(current, requestId, optionId ?? "refused"))
    await agentAnswer(session, requestId, optionId).catch(fail)
  }

  if (agents === null) return null
  if (workspaces.length === 0) {
    return <p className="text-muted-foreground">{t(connections.length === 0 ? "tools.signInFirst" : "chat.needsKeychain")}</p>
  }
  if (available.length === 0) {
    return (
      <div className="flex flex-col gap-2 text-muted-foreground">
        <p>{t("chat.noEngine")}</p>
        {agents
          .filter((a) => a.source === "known" && a.install !== null)
          .map((a) => (
            <p key={a.id} className="text-xs">
              {a.name}: {t("chat.install", { command: a.install ?? "" })}
            </p>
          ))}
      </div>
    )
  }

  return (
    <section className="flex min-h-0 flex-1 flex-col gap-3">
      <div className="flex flex-wrap items-center gap-2">
        {workspaces.length > 1 && (
          <Select value={chosenConnection ?? undefined} onValueChange={change(setConnection)} disabled={running}>
            <SelectTrigger aria-label={t("chat.workspace")} className="min-w-0 flex-1">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              {workspaces.map((c) => (
                <SelectItem key={c.id} value={c.id}>
                  {c.agent === null ? connectionName(c) : t("chat.asAgent", { agent: connectionName(c) })}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        )}
        <Select value={chosenAgent ?? undefined} onValueChange={change(setAgent)} disabled={running}>
          <SelectTrigger aria-label={t("chat.engine")}>
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            {available.map((a) => (
              <SelectItem key={a.id} value={a.id}>
                {t("chat.through", { tool: a.name })}
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
        <span className="ms-auto flex gap-2">
          {chosenConnection !== null && (
            <Button variant="outline" onClick={() => openApprovals(chosenConnection).catch(fail)}>
              {t("chat.approvals")}
            </Button>
          )}
          <Button variant="outline" disabled={running || entries.length === 0} onClick={startOver}>
            {t("chat.new")}
          </Button>
        </span>
      </div>

      <div aria-live="polite" className="flex min-h-48 flex-1 flex-col gap-3 overflow-y-auto rounded-card border border-border bg-card p-4">
        {entries.length === 0 && <p className="text-muted-foreground">{t("chat.intro")}</p>}
        {entries.map((entry, index) => (
          <EntryLine key={index} entry={entry} agent={agentName} onAnswer={answer} />
        ))}
        {running && <p className="text-xs text-muted-foreground">{t("chat.working")}</p>}
        <div ref={bottom} />
      </div>

      <form onSubmit={send} className="flex items-end gap-2">
        <Textarea
          dir="auto"
          value={message}
          onChange={(e) => setMessage(e.target.value)}
          onKeyDown={onKey}
          rows={2}
          aria-label={t("chat.message")}
          placeholder={t("chat.placeholder")}
          className="min-w-0 flex-1"
        />
        {running ? (
          <Button variant="outline" onClick={() => session !== null && agentCancel(session).catch(fail)}>
            {t("chat.stop")}
          </Button>
        ) : (
          <Button type="submit" disabled={message.trim() === ""}>
            {t("chat.send")}
          </Button>
        )}
      </form>
    </section>
  )
}

function EntryLine({ entry, agent, onAnswer }: { entry: Entry; agent: string; onAnswer: (requestId: number, optionId: string | null) => void }) {
  const { t } = useI18n()
  switch (entry.role) {
    case "you":
      return (
        <div className="flex flex-col gap-1">
          <span className="text-xs text-muted-foreground">{t("chat.you")}</span>
          <p dir="auto" className="whitespace-pre-wrap">
            {entry.text}
          </p>
        </div>
      )
    case "agent":
      return (
        <div className="flex flex-col gap-1">
          <span className="text-xs text-muted-foreground">{agent}</span>
          <p dir="auto" className="whitespace-pre-wrap">
            {entry.text}
          </p>
        </div>
      )
    case "thought":
      return (
        <p dir="auto" className="whitespace-pre-wrap text-xs text-muted-foreground">
          {t("chat.thinking")}: {entry.text}
        </p>
      )
    case "tool":
      return (
        <p className="text-xs text-muted-foreground">
          {t("chat.usedTool")} <span dir="auto">{t("chat.tool", { title: entry.title, status: entry.status })}</span>
        </p>
      )
    case "permission":
      return (
        <div className="flex flex-wrap items-center gap-2 rounded-md border border-dashed border-border p-2 text-sm">
          <span dir="auto">{t("chat.asks", { agent, title: entry.title })}</span>
          {entry.answered === null ? (
            <span className="flex gap-2">
              {entry.options
                .filter((o) => o.kind === "allow_once" || o.kind === "allow_always")
                .map((o) => (
                  <Button key={o.id} size="sm" variant="outline" onClick={() => onAnswer(entry.requestId, o.id)}>
                    {o.name}
                  </Button>
                ))}
              <Button size="sm" variant="outline" onClick={() => onAnswer(entry.requestId, null)}>
                {t("chat.refuse")}
              </Button>
            </span>
          ) : (
            <span className="text-xs text-muted-foreground">{entry.answered}</span>
          )}
        </div>
      )
    case "refused":
      return <p className="text-xs text-muted-foreground">{t("chat.refusedTool", { title: entry.title })}</p>
    case "signIn":
      return <p className="text-sm">{t("chat.signIn", { agent, methods: entry.methods.join(", ") })}</p>
    case "ended":
      return <p className="text-xs text-muted-foreground">{t("chat.ended")}</p>
    case "error":
      return (
        <p role="alert" dir="auto" className="whitespace-pre-wrap text-error-text">
          {entry.text}
        </p>
      )
  }
}
