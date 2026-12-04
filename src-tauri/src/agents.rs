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

use crate::tools::Environment;

/// Said to the agent before the person's words. The workspace's own briefing
/// comes from `init_session`, and the server enforces what it says.
pub const BRIEFING: &str = "You are chatting with a person through Whity Desktop, about their Whity workspace. Use the whity tools for everything about the workspace, and call init_session first. Don't read or change files or run commands on this computer; Whity's tools are the only ones meant for this. Answer in the person's language, briefly. When a tool says a change is waiting for approval, say so plainly: it hasn't happened yet.";

impl Locate for Environment {
    fn which(&self, name: &str) -> Option<PathBuf> {
        Environment::which(self, name)
    }
}

/// The sessions alive in this app, by id.
#[derive(Default)]
pub struct Sessions {
    next: AtomicU64,
    commands: Mutex<HashMap<String, mpsc::Sender<Command>>>,
}

impl Sessions {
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
/// server as its only MCP server, events pumped to the window.
pub fn start(
    app: &AppHandle,
    sessions: &Sessions,
    launch: AgentLaunch,
    server: WhityServer,
    sessions_dir: &Path,
) -> Result<String, String> {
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

    let session_id = id.clone();
    let app_handle = app.clone();
    tauri::async_runtime::spawn(async move {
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
        }
        let _ = std::fs::remove_dir_all(&cwd);
    });
    Ok(id)
}

pub async fn send(sessions: &Sessions, session: &str, command: Command) -> Result<(), String> {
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
        let sessions = Sessions::default();
        assert_ne!(sessions.new_id(), sessions.new_id());
        assert!(sessions.sender("nope").is_err());
    }
}
