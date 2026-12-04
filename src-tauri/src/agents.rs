//! Agents in the app (ADR 0002, decision 1): the catalogue of what this
//! computer can start, sessions against the workspace through `crates/acp`,
//! and the one rule this PR enforces on what an agent may do: only Whity's
//! tools get as far as asking the person; anything else the agent wants to
//! run on this computer is refused on the spot and said so in the thread.
//! The per-agent, per-tool Off / Ask first / Allowed screen is a later PR
//! (decision 5); until then whity tools ask, and nothing else runs.
//!
//! A session runs in an empty directory of its own under the app's data, so
//! an agent's own file tools find nothing of the person's. Events reach the
//! window as `agent:event` with the session's id; the device token and the
//! agent's process never do.

use serde::Serialize;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use tauri::{AppHandle, Emitter, Manager};
use tokio::sync::mpsc;
use whity_acp::{catalog, registry, AgentInfo, AgentLaunch, Command, Event, Locate, WhityServer};
use whity_threads::Store;

use crate::tools::Environment;

/// Said to the agent before the person's words. The workspace's own briefing
/// comes from `init_session`, and the server enforces what it says.
pub const BRIEFING: &str = "You are chatting with a person through Whity Desktop, about their Whity workspace. Use the whity tools for everything about the workspace, and call init_session first. Don't read or change files or run commands on this computer; Whity's tools are the only ones meant for this. Answer in the person's language, briefly. When a tool says a change is waiting for approval, say so plainly: it hasn't happened yet.";

impl Locate for Environment {
    fn which(&self, name: &str) -> Option<PathBuf> {
        Environment::which(self, name)
    }
}

/// The sessions alive in this app, by id, and the threads store every one
/// of them writes to (ADR 0002, decision 3).
pub struct Sessions {
    next: AtomicU64,
    commands: Mutex<HashMap<String, mpsc::Sender<Command>>>,
    /// Which thread a live session writes to.
    threads_of: Mutex<HashMap<String, String>>,
    pub store: Mutex<Store>,
}

/// What starting a conversation answers: the live session and its thread.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Started {
    pub session: String,
    pub thread: String,
}

impl Sessions {
    pub fn open(store_path: &Path) -> Result<Self, String> {
        let store = Store::open(store_path)?;
        let _ = store.prune(whity_threads::now());
        Ok(Self {
            next: AtomicU64::new(0),
            commands: Mutex::new(HashMap::new()),
            threads_of: Mutex::new(HashMap::new()),
            store: Mutex::new(store),
        })
    }

    /// The thread a live session writes to.
    pub fn thread_of(&self, session: &str) -> Option<String> {
        self.threads_of.lock().unwrap().get(session).cloned()
    }

    fn new_id(&self) -> String {
        format!("s{}", self.next.fetch_add(1, Ordering::Relaxed) + 1)
    }

    fn sender(&self, session: &str) -> Result<mpsc::Sender<Command>, String> {
        self.commands
            .lock()
            .unwrap()
            .get(session)
            .cloned()
            .ok_or_else(|| "that conversation is over".to_string())
    }
}

/// What reaches the window: the ACP event, or this app's own notice.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Envelope {
    pub session: String,
    pub event: serde_json::Value,
}

/// The cached registry, when the app has fetched it.
pub fn registry_path(data_dir: &Path) -> PathBuf {
    data_dir.join("agents").join("registry.json")
}

/// Fetch the registry into the cache when it is missing or a day old. Best effort.
pub async fn refresh_registry(data_dir: &Path) {
    let path = registry_path(data_dir);
    let fresh = std::fs::metadata(&path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|m| m.elapsed().ok())
        .is_some_and(|age| age.as_secs() < 24 * 3600);
    if fresh {
        return;
    }
    let Ok(client) = reqwest::Client::builder()
        .user_agent(concat!("whity-desktop/", env!("CARGO_PKG_VERSION")))
        .timeout(std::time::Duration::from_secs(30))
        .build()
    else {
        return;
    };
    let Ok(response) = client.get(registry::URL).send().await else {
        return;
    };
    let Ok(response) = response.error_for_status() else {
        return;
    };
    let Ok(text) = response.text().await else {
        return;
    };
    if registry::parse(&text).is_ok() {
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let _ = std::fs::write(&path, text);
    }
}

/// Every agent the window may offer: the three built in, then the registry.
pub fn list(env: &Environment, data_dir: &Path) -> Vec<AgentInfo> {
    let mut agents = catalog::known(env);
    if let Ok(entries) = registry::load(&registry_path(data_dir)) {
        let platform = registry::platform_key();
        let known_ids = ["claude-acp", "codex-acp", "antigravity-acp"];
        agents.extend(
            entries
                .iter()
                .filter(|e| !known_ids.contains(&e.id.as_str()))
                .map(|e| e.info(env, &platform)),
        );
    }
    agents
}

/// How to start `agent` here: one of the three, or a registry entry.
pub fn launch_for(agent: &str, env: &Environment, data_dir: &Path) -> Result<AgentLaunch, String> {
    if let Some(id) = agent.strip_prefix("registry:") {
        let entries = registry::load(&registry_path(data_dir))?;
        let entry = entries
            .iter()
            .find(|e| e.id == id)
            .ok_or_else(|| "that agent isn't in the registry".to_string())?;
        return entry.launch(env).ok_or_else(|| {
            "this computer can't start that agent yet; install it first".to_string()
        });
    }
    catalog::launch_for(agent, env)
}

/// Whether a tool call is one of Whity's, by the name the agent gives it or
/// its title. Whity's tools arrive as `mcp__whity__*` or under the server's name.
pub fn is_whity_tool(name: Option<&str>, title: &str) -> bool {
    let name = name.unwrap_or_default().to_ascii_lowercase();
    let title = title.to_ascii_lowercase();
    name.starts_with("mcp__whity__")
        || name.contains("whity")
        || title.starts_with("whity")
        || title.contains("mcp__whity")
}

/// Start a session: the agent as a subprocess in an empty directory, Whity's
/// server as its only MCP server, events pumped to the window and written to
/// the thread. With `thread`, an earlier thread is taken up again: the agent
/// resumes its own session when it can, and the replayed history is shown
/// but not written twice.
#[allow(clippy::too_many_arguments)]
pub fn start(
    app: &AppHandle,
    sessions: &Sessions,
    launch: AgentLaunch,
    server: WhityServer,
    sessions_dir: &Path,
    agent_id: &str,
    connection: &str,
    thread: Option<String>,
) -> Result<Started, String> {
    let (thread_id, resume) = {
        let store = sessions.store.lock().unwrap();
        match thread {
            Some(id) => {
                let existing = store
                    .get(&id)?
                    .ok_or_else(|| "no such thread".to_string())?;
                if existing.state == whity_threads::State::Settled {
                    store.reopen(&id)?;
                }
                (id, existing.agent_session)
            }
            None => (store.create(connection, agent_id)?.id, None),
        }
    };
    let id = sessions.new_id();
    let cwd = sessions_dir.join(&id);
    std::fs::create_dir_all(&cwd)
        .map_err(|e| format!("couldn't make the session's folder: {e}"))?;
    let (event_tx, mut events) = mpsc::unbounded_channel::<Event>();
    let (command_tx, command_rx) = mpsc::channel::<Command>(32);
    sessions
        .commands
        .lock()
        .unwrap()
        .insert(id.clone(), command_tx.clone());
    sessions
        .threads_of
        .lock()
        .unwrap()
        .insert(id.clone(), thread_id.clone());

    let session_id = id.clone();
    let app_handle = app.clone();
    let pump_thread = thread_id.clone();
    let resuming = resume.is_some();
    tauri::async_runtime::spawn(async move {
        // While an earlier conversation is replayed, its events are already in
        // the thread: shown, not written again.
        let mut replaying = resuming;
        while let Some(event) = events.recv().await {
            let value = match &event {
                Event::Permission {
                    request_id,
                    tool_call_id,
                    title,
                    ..
                } if !is_whity_tool(None, title.as_deref().unwrap_or_default()) => {
                    // Refused on the spot: the agent wanted something on this
                    // computer that is not Whity's. The person is told, not asked.
                    let _ = command_tx
                        .send(Command::Answer {
                            request_id: *request_id,
                            option_id: None,
                        })
                        .await;
                    serde_json::json!({
                        "kind": "refused",
                        "toolCallId": tool_call_id,
                        "title": title,
                    })
                }
                other => serde_json::to_value(other).unwrap_or(serde_json::Value::Null),
            };
            if matches!(event, Event::Ready { .. }) {
                replaying = false;
            }
            if !replaying {
                if let Some(sessions) = app_handle.try_state::<Sessions>() {
                    let _ = sessions
                        .store
                        .lock()
                        .unwrap()
                        .append_event(&pump_thread, &value);
                }
            }
            let _ = app_handle.emit(
                "agent:event",
                Envelope {
                    session: session_id.clone(),
                    event: value,
                },
            );
        }
    });

    let run_id = id.clone();
    let app_handle = app.clone();
    tauri::async_runtime::spawn(async move {
        let outcome = whity_acp::run(
            launch.agent(),
            cwd.clone(),
            vec![server.mcp_server()],
            Some(BRIEFING.to_string()),
            resume,
            event_tx,
            command_rx,
        )
        .await;
        if let Err(error) = outcome {
            let _ = app_handle.emit(
                "agent:event",
                Envelope {
                    session: run_id.clone(),
                    event: serde_json::json!({"kind": "failed", "message": error}),
                },
            );
        }
        if let Some(sessions) = app_handle.try_state::<Sessions>() {
            sessions.commands.lock().unwrap().remove(&run_id);
            sessions.threads_of.lock().unwrap().remove(&run_id);
        }
        let _ = std::fs::remove_dir_all(&cwd);
    });
    Ok(Started {
        session: id,
        thread: thread_id,
    })
}

/// A command to a live session. The person's words go into the thread before
/// the agent sees them.
pub async fn send(sessions: &Sessions, session: &str, command: Command) -> Result<(), String> {
    if let Command::Prompt(text) = &command {
        if let Some(thread) = sessions.thread_of(session) {
            sessions
                .store
                .lock()
                .unwrap()
                .append_prompt(&thread, text)?;
        }
    }
    sessions
        .sender(session)?
        .send(command)
        .await
        .map_err(|_| "that conversation is over".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn whity_tools_are_told_apart_by_name_or_title() {
        assert!(is_whity_tool(
            Some("mcp__whity__call_operation"),
            "Call operation"
        ));
        assert!(is_whity_tool(None, "whity: search_operations"));
        assert!(!is_whity_tool(Some("Bash"), "Run ls -la"));
        assert!(!is_whity_tool(None, "Read /etc/passwd"));
    }

    #[test]
    fn session_ids_are_fresh() {
        let dir = tempfile::tempdir().unwrap();
        let sessions = Sessions::open(&dir.path().join("threads.sqlite")).unwrap();
        assert_ne!(sessions.new_id(), sessions.new_id());
        assert!(sessions.sender("nope").is_err());
        assert!(sessions.thread_of("nope").is_none());
    }
}
