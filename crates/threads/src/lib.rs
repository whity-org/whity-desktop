//! Threads with history (ADR 0002, decision 3).
//!
//! A thread is one conversation with one agent about one workspace. Nothing
//! in it is summarised away: every prompt the person sent and every event the
//! agent produced is a numbered record, and a thread's view is built from its
//! records, so "edit from here" and a faithful export are possible later.
//! The list is an inbox: a thread is `running` while a turn is on, `waiting`
//! when the agent asked something and nobody answered yet, `idle` between
//! turns, `settled` when the person is done with it; pinned threads stay at
//! the top, a snoozed one hides until its time, and settled threads leave the
//! list seven days after they settled. Search is full-text over what was
//! said. Nothing here leaves the computer.
//!
//! Records are JSON with a `kind`, as `crates/acp` emits them, plus the
//! person's own `prompt` records; this crate reads only the few fields it
//! needs for state and search and stores the rest as it came.

use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::{params, Connection, OptionalExtension};
use serde::Serialize;
use serde_json::Value;

/// Where a thread stands in the inbox.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    /// A turn is on.
    Running,
    /// The agent asked something and waits for the person.
    Waiting,
    /// Between turns.
    Idle,
    /// The person is done with it.
    Settled,
}

impl State {
    fn as_str(self) -> &'static str {
        match self {
            State::Running => "running",
            State::Waiting => "waiting",
            State::Idle => "idle",
            State::Settled => "settled",
        }
    }

    fn parse(text: &str) -> State {
        match text {
            "running" => State::Running,
            "waiting" => State::Waiting,
            "settled" => State::Settled,
            _ => State::Idle,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Thread {
    pub id: String,
    /// The workspace connection it runs against.
    pub connection: String,
    /// The agent that answers, as the catalogue names it.
    pub agent: String,
    /// The first words of the first prompt until the person renames it.
    pub title: String,
    pub state: State,
    pub pinned: bool,
    /// Seconds since the Unix epoch; hidden from the inbox until then.
    pub snoozed_until: Option<i64>,
    pub created_at: i64,
    pub updated_at: i64,
    pub settled_at: Option<i64>,
    /// The agent's own session id, to resume the conversation with it.
    pub agent_session: Option<String>,
    /// The last thing the agent said, for the list.
    pub last_text: Option<String>,
}

/// One record of a thread: a prompt or an agent event.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Record {
    pub seq: i64,
    pub at: i64,
    /// `prompt`, or the event's own kind.
    pub kind: String,
    pub body: Value,
}

/// A search hit: the thread and the words around the match.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Hit {
    pub thread: Thread,
    pub snippet: String,
}

/// Which threads a list shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum View {
    /// What needs or may want attention: not settled, not snoozed.
    Inbox,
    /// Everything that is not yet pruned.
    All,
}

/// Settled threads leave the inbox after this long.
pub const SETTLED_KEEP_SECS: i64 = 7 * 24 * 3600;

pub struct Store {
    conn: Connection,
}

pub fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

impl Store {
    pub fn open(path: &Path) -> Result<Self, String> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let conn =
            Connection::open(path).map_err(|e| format!("couldn't open {}: {e}", path.display()))?;
        Self::from(conn)
    }

    pub fn in_memory() -> Result<Self, String> {
        Self::from(Connection::open_in_memory().map_err(|e| e.to_string())?)
    }

    fn from(conn: Connection) -> Result<Self, String> {
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA foreign_keys = ON;
             CREATE TABLE IF NOT EXISTS threads (
                 id            TEXT PRIMARY KEY,
                 connection    TEXT NOT NULL,
                 agent         TEXT NOT NULL,
                 title         TEXT NOT NULL DEFAULT '',
                 state         TEXT NOT NULL DEFAULT 'idle',
                 pinned        INTEGER NOT NULL DEFAULT 0,
                 snoozed_until INTEGER,
                 created_at    INTEGER NOT NULL,
                 updated_at    INTEGER NOT NULL,
                 settled_at    INTEGER,
                 agent_session TEXT,
                 last_text     TEXT
             );
             CREATE TABLE IF NOT EXISTS records (
                 thread_id TEXT NOT NULL REFERENCES threads(id) ON DELETE CASCADE,
                 seq       INTEGER NOT NULL,
                 at        INTEGER NOT NULL,
                 kind      TEXT NOT NULL,
                 body      TEXT NOT NULL,
                 PRIMARY KEY (thread_id, seq)
             );
             CREATE VIRTUAL TABLE IF NOT EXISTS said USING fts5(thread_id UNINDEXED, seq UNINDEXED, text);",
        )
        .map_err(|e| format!("couldn't prepare the threads store: {e}"))?;
        Ok(Self { conn })
    }

    /// A new thread, idle and untitled until its first prompt.
    pub fn create(&self, connection: &str, agent: &str) -> Result<Thread, String> {
        let id = new_id();
        let at = now();
        self.conn
            .execute(
                "INSERT INTO threads (id, connection, agent, created_at, updated_at) VALUES (?1, ?2, ?3, ?4, ?4)",
                params![id, connection, agent, at],
            )
            .map_err(db)?;
        self.get(&id)?
            .ok_or_else(|| "the thread vanished".to_string())
    }

    pub fn get(&self, id: &str) -> Result<Option<Thread>, String> {
        self.conn
            .query_row(
                "SELECT id, connection, agent, title, state, pinned, snoozed_until, created_at, updated_at, settled_at, agent_session, last_text
                 FROM threads WHERE id = ?1",
                params![id],
                row_to_thread,
            )
            .optional()
            .map_err(db)
    }

    /// The person's words, as a `prompt` record; the first one titles the thread.
    pub fn append_prompt(&self, id: &str, text: &str) -> Result<i64, String> {
        let seq = self.append(
            id,
            "prompt",
            &serde_json::json!({ "kind": "prompt", "text": text }),
        )?;
        self.index(id, seq, text)?;
        let title: String = self
            .conn
            .query_row(
                "SELECT title FROM threads WHERE id = ?1",
                params![id],
                |r| r.get(0),
            )
            .map_err(db)?;
        if title.is_empty() {
            self.conn
                .execute(
                    "UPDATE threads SET title = ?2 WHERE id = ?1",
                    params![id, title_of(text)],
                )
                .map_err(db)?;
        }
        self.conn
            .execute(
                "UPDATE threads SET last_text = '' WHERE id = ?1",
                params![id],
            )
            .map_err(db)?;
        self.conn
            .execute(
                "UPDATE threads SET last_text = '' WHERE id = ?1",
                params![id],
            )
            .map_err(db)?;
        self.conn
            .execute(
                "UPDATE threads SET last_text = '' WHERE id = ?1",
                params![id],
            )
            .map_err(db)?;
        self.conn
            .execute(
                "UPDATE threads SET last_text = '' WHERE id = ?1",
                params![id],
            )
            .map_err(db)?;
        self.set_state(id, State::Running)?;
        Ok(seq)
    }

    /// An agent event as `crates/acp` emits it (or this app's own notice), with
    /// its `kind`; the thread's state follows from it.
    pub fn append_event(&self, id: &str, event: &Value) -> Result<i64, String> {
        let kind = event["kind"].as_str().unwrap_or("other").to_string();
        let seq = self.append(id, &kind, event)?;
        match kind.as_str() {
            "text" => {
                if let Some(text) = event["text"].as_str() {
                    self.index(id, seq, text)?;
                    self.conn
                        .execute(
                            "UPDATE threads SET last_text = substr(COALESCE(last_text, '') || ?2, -400) WHERE id = ?1",
                            params![id, text],
                        )
                        .map_err(db)?;
                }
                self.set_state(id, State::Running)?;
            }
            "permission" => self.set_state(id, State::Waiting)?,
            "stopped" | "failed" | "closed" | "needsSignIn" => self.set_state(id, State::Idle)?,
            "toolCall" | "toolCallUpdate" | "thought" | "plan" | "refused" => {
                self.set_state(id, State::Running)?
            }
            "ready" => {
                if let Some(session) = event["sessionId"].as_str() {
                    self.set_agent_session(id, session)?;
                }
            }
            _ => {}
        }
        Ok(seq)
    }

    fn append(&self, id: &str, kind: &str, body: &Value) -> Result<i64, String> {
        let at = now();
        let seq: i64 = self
            .conn
            .query_row(
                "SELECT COALESCE(MAX(seq), 0) + 1 FROM records WHERE thread_id = ?1",
                params![id],
                |r| r.get(0),
            )
            .map_err(db)?;
        self.conn
            .execute(
                "INSERT INTO records (thread_id, seq, at, kind, body) VALUES (?1, ?2, ?3, ?4, ?5)",
                params![id, seq, at, kind, body.to_string()],
            )
            .map_err(db)?;
        self.conn
            .execute(
                "UPDATE threads SET updated_at = ?2 WHERE id = ?1",
                params![id, at],
            )
            .map_err(db)?;
        Ok(seq)
    }

    fn index(&self, id: &str, seq: i64, text: &str) -> Result<(), String> {
        self.conn
            .execute(
                "INSERT INTO said (thread_id, seq, text) VALUES (?1, ?2, ?3)",
                params![id, seq, text],
            )
            .map(|_| ())
            .map_err(db)
    }

    /// The thread's records from `after` (exclusive), oldest first.
    pub fn records(&self, id: &str, after: i64) -> Result<Vec<Record>, String> {
        let mut statement = self
            .conn
            .prepare("SELECT seq, at, kind, body FROM records WHERE thread_id = ?1 AND seq > ?2 ORDER BY seq")
            .map_err(db)?;
        let rows = statement
            .query_map(params![id, after], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                ))
            })
            .map_err(db)?;
        let mut out = Vec::new();
        for row in rows {
            let (seq, at, kind, body) = row.map_err(db)?;
            out.push(Record {
                seq,
                at,
                kind,
                body: serde_json::from_str(&body).unwrap_or(Value::Null),
            });
        }
        Ok(out)
    }

    /// The list for a view, pinned first, then by last activity.
    pub fn list(&self, view: View, now: i64) -> Result<Vec<Thread>, String> {
        let condition = match view {
            View::Inbox => "state != 'settled' AND (snoozed_until IS NULL OR snoozed_until <= ?1)",
            View::All => "1 = 1 OR ?1 = ?1",
        };
        let sql = format!(
            "SELECT id, connection, agent, title, state, pinned, snoozed_until, created_at, updated_at, settled_at, agent_session, last_text
             FROM threads WHERE {condition} ORDER BY pinned DESC, updated_at DESC"
        );
        let mut statement = self.conn.prepare(&sql).map_err(db)?;
        let rows = statement
            .query_map(params![now], row_to_thread)
            .map_err(db)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(db)
    }

    pub fn set_pinned(&self, id: &str, pinned: bool) -> Result<(), String> {
        self.conn
            .execute(
                "UPDATE threads SET pinned = ?2 WHERE id = ?1",
                params![id, pinned],
            )
            .map(|_| ())
            .map_err(db)
    }

    pub fn snooze(&self, id: &str, until: Option<i64>) -> Result<(), String> {
        self.conn
            .execute(
                "UPDATE threads SET snoozed_until = ?2 WHERE id = ?1",
                params![id, until],
            )
            .map(|_| ())
            .map_err(db)
    }

    /// Done with it; it leaves the inbox at once and the store after a week.
    pub fn settle(&self, id: &str) -> Result<(), String> {
        self.conn
            .execute(
                "UPDATE threads SET state = 'settled', settled_at = ?2, pinned = 0 WHERE id = ?1",
                params![id, now()],
            )
            .map(|_| ())
            .map_err(db)
    }

    /// Back into the inbox.
    pub fn reopen(&self, id: &str) -> Result<(), String> {
        self.conn
            .execute(
                "UPDATE threads SET state = 'idle', settled_at = NULL WHERE id = ?1",
                params![id],
            )
            .map(|_| ())
            .map_err(db)
    }

    pub fn rename(&self, id: &str, title: &str) -> Result<(), String> {
        self.conn
            .execute(
                "UPDATE threads SET title = ?2 WHERE id = ?1",
                params![id, title_of(title)],
            )
            .map(|_| ())
            .map_err(db)
    }

    pub fn set_agent_session(&self, id: &str, session: &str) -> Result<(), String> {
        self.conn
            .execute(
                "UPDATE threads SET agent_session = ?2 WHERE id = ?1",
                params![id, session],
            )
            .map(|_| ())
            .map_err(db)
    }

    fn set_state(&self, id: &str, state: State) -> Result<(), String> {
        // A settled thread stays settled until the person reopens it.
        self.conn
            .execute(
                "UPDATE threads SET state = ?2 WHERE id = ?1 AND state != 'settled'",
                params![id, state.as_str()],
            )
            .map(|_| ())
            .map_err(db)
    }

    /// Full-text search over prompts and the agent's answers.
    pub fn search(&self, query: &str, limit: usize) -> Result<Vec<Hit>, String> {
        let query = fts_query(query);
        if query.is_empty() {
            return Ok(vec![]);
        }
        let mut statement = self
            .conn
            .prepare(
                "SELECT thread_id, snippet(said, 2, '', '', '…', 12) FROM said
                 WHERE said MATCH ?1 ORDER BY rank LIMIT ?2",
            )
            .map_err(db)?;
        let rows = statement
            .query_map(params![query, limit as i64], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            })
            .map_err(db)?;
        let mut hits = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for row in rows {
            let (thread_id, snippet) = row.map_err(db)?;
            if !seen.insert(thread_id.clone()) {
                continue;
            }
            if let Some(thread) = self.get(&thread_id)? {
                hits.push(Hit { thread, snippet });
            }
        }
        Ok(hits)
    }

    /// The thread as plain text, oldest first: who said what, and what the
    /// agent did, with no markup.
    pub fn export(&self, id: &str) -> Result<String, String> {
        let thread = self.get(id)?.ok_or_else(|| "no such thread".to_string())?;
        let mut out = format!(
            "{}\n{} with {}\n\n",
            thread.title, thread.connection, thread.agent
        );
        let mut answer = String::new();
        let flush = |out: &mut String, answer: &mut String| {
            if !answer.is_empty() {
                out.push_str(&format!("Agent: {}\n\n", answer.trim()));
                answer.clear();
            }
        };
        for record in self.records(id, 0)? {
            match record.kind.as_str() {
                "text" => answer.push_str(record.body["text"].as_str().unwrap_or_default()),
                "prompt" => {
                    flush(&mut out, &mut answer);
                    out.push_str(&format!(
                        "You: {}\n\n",
                        record.body["text"].as_str().unwrap_or_default()
                    ));
                }
                "toolCall" => {
                    flush(&mut out, &mut answer);
                    out.push_str(&format!(
                        "Tool: {}\n\n",
                        record.body["title"].as_str().unwrap_or_default()
                    ));
                }
                "permission" => {
                    flush(&mut out, &mut answer);
                    out.push_str(&format!(
                        "Asked: {}\n\n",
                        record.body["title"].as_str().unwrap_or_default()
                    ));
                }
                "refused" => {
                    flush(&mut out, &mut answer);
                    out.push_str(&format!(
                        "Refused: {}\n\n",
                        record.body["title"].as_str().unwrap_or_default()
                    ));
                }
                _ => {}
            }
        }
        flush(&mut out, &mut answer);
        Ok(out)
    }

    /// Delete threads settled longer ago than [`SETTLED_KEEP_SECS`]; returns how many.
    pub fn prune(&self, now: i64) -> Result<usize, String> {
        let cutoff = now - SETTLED_KEEP_SECS;
        let mut statement = self
            .conn
            .prepare("SELECT id FROM threads WHERE state = 'settled' AND settled_at IS NOT NULL AND settled_at < ?1")
            .map_err(db)?;
        let ids: Vec<String> = statement
            .query_map(params![cutoff], |r| r.get(0))
            .map_err(db)?
            .collect::<Result<_, _>>()
            .map_err(db)?;
        for id in &ids {
            self.conn
                .execute("DELETE FROM said WHERE thread_id = ?1", params![id])
                .map_err(db)?;
            self.conn
                .execute("DELETE FROM threads WHERE id = ?1", params![id])
                .map_err(db)?;
        }
        Ok(ids.len())
    }

    pub fn delete(&self, id: &str) -> Result<(), String> {
        self.conn
            .execute("DELETE FROM said WHERE thread_id = ?1", params![id])
            .map_err(db)?;
        self.conn
            .execute("DELETE FROM threads WHERE id = ?1", params![id])
            .map_err(db)?;
        Ok(())
    }
}

fn row_to_thread(r: &rusqlite::Row<'_>) -> rusqlite::Result<Thread> {
    Ok(Thread {
        id: r.get(0)?,
        connection: r.get(1)?,
        agent: r.get(2)?,
        title: r.get(3)?,
        state: State::parse(&r.get::<_, String>(4)?),
        pinned: r.get::<_, i64>(5)? != 0,
        snoozed_until: r.get(6)?,
        created_at: r.get(7)?,
        updated_at: r.get(8)?,
        settled_at: r.get(9)?,
        agent_session: r.get(10)?,
        last_text: r.get(11)?,
    })
}

/// The first line of the words, cut to a readable length.
pub fn title_of(text: &str) -> String {
    let line = text
        .lines()
        .find(|l| !l.trim().is_empty())
        .unwrap_or("")
        .trim();
    let mut title: String = line.chars().take(80).collect();
    if line.chars().count() > 80 {
        title.push('…');
    }
    title
}

/// Plain words to an FTS5 query: each word quoted, so the person's
/// punctuation can't become syntax; words are matched as prefixes.
pub fn fts_query(text: &str) -> String {
    text.split_whitespace()
        .map(|w| w.replace('"', ""))
        .filter(|w| !w.is_empty())
        .map(|w| format!("\"{w}\"*"))
        .collect::<Vec<_>>()
        .join(" ")
}

fn new_id() -> String {
    let mut bytes = [0u8; 12];
    rand::Rng::fill(&mut rand::thread_rng(), &mut bytes);
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn db(e: rusqlite::Error) -> String {
    format!("threads store: {e}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_thread_is_titled_by_its_first_prompt_and_moves_through_the_states() {
        let store = Store::in_memory().unwrap();
        let thread = store.create("c1", "claude-code").unwrap();
        assert_eq!(thread.state, State::Idle);
        store
            .append_prompt(&thread.id, "Find Example Bakery's open invoices\nplease")
            .unwrap();
        let thread = store.get(&thread.id).unwrap().unwrap();
        assert_eq!(thread.title, "Find Example Bakery's open invoices");
        assert_eq!(thread.state, State::Running);

        store
            .append_event(
                &thread.id,
                &json!({"kind": "ready", "sessionId": "sess-9", "agent": null}),
            )
            .unwrap();
        store.append_event(&thread.id, &json!({"kind": "permission", "requestId": 1, "toolCallId": "c1", "title": "whity: find"})).unwrap();
        assert_eq!(
            store.get(&thread.id).unwrap().unwrap().state,
            State::Waiting
        );
        store
            .append_event(
                &thread.id,
                &json!({"kind": "text", "text": "Two invoices are open."}),
            )
            .unwrap();
        store
            .append_event(
                &thread.id,
                &json!({"kind": "stopped", "reason": "end_turn"}),
            )
            .unwrap();
        let thread = store.get(&thread.id).unwrap().unwrap();
        assert_eq!(thread.state, State::Idle);
        assert_eq!(thread.agent_session.as_deref(), Some("sess-9"));
        assert_eq!(thread.last_text.as_deref(), Some("Two invoices are open."));
        assert_eq!(store.records(&thread.id, 0).unwrap().len(), 5);
        assert_eq!(store.records(&thread.id, 3).unwrap().len(), 2);
    }

    #[test]
    fn the_inbox_shows_pinned_first_and_hides_snoozed_and_settled() {
        let store = Store::in_memory().unwrap();
        let a = store.create("c1", "codex").unwrap();
        let b = store.create("c1", "codex").unwrap();
        let c = store.create("c1", "codex").unwrap();
        let d = store.create("c1", "codex").unwrap();
        store.set_pinned(&a.id, true).unwrap();
        store.snooze(&b.id, Some(now() + 3600)).unwrap();
        store.settle(&c.id).unwrap();
        let inbox = store.list(View::Inbox, now()).unwrap();
        let ids: Vec<&str> = inbox.iter().map(|t| t.id.as_str()).collect();
        assert_eq!(ids.first().copied(), Some(a.id.as_str()), "pinned first");
        assert!(ids.contains(&d.id.as_str()));
        assert!(!ids.contains(&b.id.as_str()), "snoozed is hidden");
        assert!(!ids.contains(&c.id.as_str()), "settled is hidden");
        assert_eq!(store.list(View::All, now()).unwrap().len(), 4);
        assert!(
            store
                .list(View::Inbox, now() + 7200)
                .unwrap()
                .iter()
                .any(|t| t.id == b.id),
            "the snooze ends"
        );

        // A settled thread stays settled whatever the agent says, until reopened.
        store
            .append_event(&c.id, &json!({"kind": "text", "text": "late"}))
            .unwrap();
        assert_eq!(store.get(&c.id).unwrap().unwrap().state, State::Settled);
        store.reopen(&c.id).unwrap();
        assert_eq!(store.get(&c.id).unwrap().unwrap().state, State::Idle);
    }

    #[test]
    fn settled_threads_leave_after_a_week_and_search_finds_what_was_said() {
        let store = Store::in_memory().unwrap();
        let t = store.create("c1", "claude-code").unwrap();
        store
            .append_prompt(&t.id, "Where is the sourdough order?")
            .unwrap();
        store
            .append_event(
                &t.id,
                &json!({"kind": "text", "text": "The sourdough order is with Awss Haddad."}),
            )
            .unwrap();
        let other = store.create("c1", "claude-code").unwrap();
        store.append_prompt(&other.id, "Unrelated").unwrap();

        let hits = store.search("sourdough", 10).unwrap();
        assert_eq!(hits.len(), 1, "one thread, not one hit per record");
        assert_eq!(hits[0].thread.id, t.id);
        assert!(hits[0].snippet.to_lowercase().contains("sourdough"));
        assert!(store
            .search("\"; DROP TABLE threads; --", 10)
            .unwrap()
            .is_empty());
        assert_eq!(store.search("", 10).unwrap().len(), 0);

        store.settle(&other.id).unwrap();
        assert_eq!(store.prune(now()).unwrap(), 0, "settled today stays");
        assert_eq!(store.prune(now() + SETTLED_KEEP_SECS + 1).unwrap(), 1);
        assert!(store.get(&other.id).unwrap().is_none());
        assert!(
            store.search("Unrelated", 10).unwrap().is_empty(),
            "its words left the index too"
        );
    }

    #[test]
    fn the_export_reads_as_a_conversation() {
        let store = Store::in_memory().unwrap();
        let t = store.create("app.whity.dev", "codex").unwrap();
        store.append_prompt(&t.id, "Hello").unwrap();
        store.append_event(&t.id, &json!({"kind": "toolCall", "id": "c1", "title": "Look up the customer", "toolKind": "read", "status": "pending", "name": null, "input": null})).unwrap();
        store
            .append_event(&t.id, &json!({"kind": "text", "text": "Hi "}))
            .unwrap();
        store
            .append_event(&t.id, &json!({"kind": "text", "text": "there."}))
            .unwrap();
        let text = store.export(&t.id).unwrap();
        assert_eq!(text, "Hello\napp.whity.dev with codex\n\nYou: Hello\n\nTool: Look up the customer\n\nAgent: Hi there.\n\n");
    }

    #[test]
    fn the_store_survives_being_reopened() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("threads.sqlite");
        let id = {
            let store = Store::open(&path).unwrap();
            let t = store.create("c1", "codex").unwrap();
            store.append_prompt(&t.id, "Keep me").unwrap();
            t.id
        };
        let store = Store::open(&path).unwrap();
        assert_eq!(store.get(&id).unwrap().unwrap().title, "Keep me");
        assert_eq!(fts_query("hello  world"), "\"hello\"* \"world\"*");
        assert_eq!(title_of("\n\n  a title  \nmore"), "a title");
    }
}
