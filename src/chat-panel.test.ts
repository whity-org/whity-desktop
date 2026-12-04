import { describe, expect, it } from "vitest"
import { answered, applyEvent, type Entry } from "./chat-panel"

describe("applyEvent", () => {
  it("grows the answer in progress", () => {
    let entries: Entry[] = [{ role: "you", text: "hi" }]
    entries = applyEvent(entries, { kind: "text", text: "Hel" })
    entries = applyEvent(entries, { kind: "text", text: "lo" })
    expect(entries).toEqual([
      { role: "you", text: "hi" },
      { role: "agent", text: "Hello" },
    ])
  })

  it("keeps a tool call as one card and updates it in place", () => {
    let entries: Entry[] = [{ role: "agent", text: "Looking" }]
    entries = applyEvent(entries, { kind: "toolCall", id: "c1", title: "Find the customer", toolKind: "read", status: "pending", name: "mcp__whity__call_operation", input: null })
    entries = applyEvent(entries, { kind: "toolCallUpdate", id: "c1", status: "completed", title: null, content: [], output: null })
    entries = applyEvent(entries, { kind: "text", text: "Found it" })
    expect(entries).toEqual([
      { role: "agent", text: "Looking" },
      { role: "tool", id: "c1", title: "Find the customer", status: "completed", name: "mcp__whity__call_operation" },
      { role: "agent", text: "Found it" },
    ])
  })

  it("shows a permission request until it is answered", () => {
    const options = [{ id: "yes", name: "Allow", kind: "allow_once" as const }]
    let entries = applyEvent([], { kind: "permission", requestId: 7, toolCallId: "c1", title: "Call whity", toolKind: "other", input: null, options })
    expect(entries[0]).toEqual({ role: "permission", requestId: 7, title: "Call whity", options, answered: null })
    entries = answered(entries, 7, "Allow")
    expect(entries[0]).toMatchObject({ answered: "Allow" })
  })

  it("tells about refusals, sign-in and the end", () => {
    let entries = applyEvent([], { kind: "refused", toolCallId: "c2", title: "Run ls" })
    entries = applyEvent(entries, { kind: "needsSignIn", methods: ["Sign in with the CLI"] })
    entries = applyEvent(entries, { kind: "closed" })
    expect(entries).toEqual([{ role: "refused", title: "Run ls" }, { role: "signIn", methods: ["Sign in with the CLI"] }, { role: "ended" }])
  })

  it("keeps an error as its own line and ignores what it does not show", () => {
    expect(applyEvent([], { kind: "failed", message: "Not logged in" })).toEqual([{ role: "error", text: "Not logged in" }])
    expect(applyEvent([], { kind: "mode", mode: "plan" })).toEqual([])
  })
})
