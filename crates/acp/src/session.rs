//! One agent session, start to finish: connect, `initialize`, `session/new`
//! with Whity's MCP server, then prompts and cancels in, updates and
//! permission requests out, until the app closes it.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use agent_client_protocol::schema::ProtocolVersion;
use agent_client_protocol::v1::schema::{
    CancelNotification, ContentBlock, Implementation, InitializeRequest, LoadSessionRequest,
    McpServer, NewSessionRequest, PermissionOptionKind, PromptRequest, RequestPermissionOutcome,
    RequestPermissionRequest, RequestPermissionResponse, SelectedPermissionOutcome,
    SessionNotification, SessionUpdate, StopReason, SystemPrompt, TextContent, ToolCallContent,
    ToolCallStatus, ToolKind,
};
use agent_client_protocol::v1::ConnectionTo;
use agent_client_protocol::{Agent, Client, ConnectTo, ErrorCode};
use serde::Serialize;
use serde_json::Value;
use tokio::sync::mpsc;

/// What the app hears from an agent session, in order.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", tag = "kind")]
pub enum Event {
    /// The agent is up and the session exists. When `resumed`, the agent
    /// replayed the earlier conversation as updates before this.
    Ready {
        session_id: String,
        /// The agent's own name and version, when it says.
        agent: Option<String>,
        resumed: bool,
    },
    /// The agent wants the person to sign in to it first, in its own way;
    /// `methods` are the agent's words for how.
    NeedsSignIn { methods: Vec<String> },
    /// A piece of the agent's answer.
    Text { text: String },
    /// A piece of the agent's thinking, when it shares it.
    Thought { text: String },
    /// The agent is calling a tool.
    ToolCall {
        id: String,
        title: String,
        tool_kind: String,
        status: String,
        /// The tool's name when the agent gives it, `whity`'s tools among them.
        name: Option<String>,
        input: Option<Value>,
    },
    /// A tool call moved on: a new status, title, result text or output.
    ToolCallUpdate {
        id: String,
        status: Option<String>,
        title: Option<String>,
        content: Vec<ToolContentView>,
        output: Option<Value>,
    },
    /// The agent's plan for the turn.
    Plan { entries: Vec<PlanEntryView> },
    /// The agent changed mode.
    Mode { mode: String },
    /// The agent asks whether it may do something; answer with
    /// [`Command::Answer`] carrying one of the options, or none to refuse.
    Permission {
        request_id: u64,
        tool_call_id: String,
        title: Option<String>,
        tool_kind: Option<String>,
        input: Option<Value>,
        options: Vec<PermissionOptionView>,
    },
    /// The turn ended.
    Stopped { reason: String },
    /// A turn failed; the session may go on.
    Failed { message: String },
    /// The session is over.
    Closed,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanEntryView {
    pub content: String,
    pub status: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PermissionOptionView {
    pub id: String,
    pub name: String,
    /// `allow_once`, `allow_always`, `reject_once` or `reject_always`.
    pub kind: String,
}

/// A piece of a tool call's result as the app shows it.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", tag = "kind")]
pub enum ToolContentView {
    Text {
        text: String,
    },
    Diff {
        path: String,
        old_text: Option<String>,
        new_text: String,
    },
    /// Something this app does not draw (a terminal, a nested session).
    Other,
}

/// What the app says to an agent session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    /// The person's words for a new turn.
    Prompt(String),
    /// Stop the running turn.
    Cancel,
    /// The answer to a [`Event::Permission`]: the chosen option, or none to refuse.
    Answer {
        request_id: u64,
        option_id: Option<String>,
    },
    /// End the session and let the agent go.
    Close,
}

type Answerer = Box<dyn FnOnce(Option<String>) + Send>;
type Pending = Arc<Mutex<HashMap<u64, Answerer>>>;

/// Run one session against `agent` (a subprocess from [`crate::AgentLaunch::agent`],
/// or any other transport) until [`Command::Close`] or the agent goes away.
/// `cwd` is the directory the agent works in; `servers` are the MCP servers it
/// may use, which for Whity is [`crate::WhityServer::mcp_server`] alone.
pub async fn run(
    agent: impl ConnectTo<Client> + 'static,
    cwd: PathBuf,
    servers: Vec<McpServer>,
    system_prompt: Option<String>,
    resume: Option<String>,
    events: mpsc::UnboundedSender<Event>,
    mut commands: mpsc::Receiver<Command>,
) -> Result<(), String> {
    let pending: Pending = Arc::new(Mutex::new(HashMap::new()));
    let next_request = Arc::new(AtomicU64::new(1));
    let notify_events = events.clone();
    let permission_events = events.clone();
    let permission_pending = pending.clone();

    let outcome = Client
        .v1()
        .name("whity-desktop")
        .on_receive_notification(
            async move |notification: SessionNotification, _cx| {
                if let Some(event) = event_of(notification.update) {
                    let _ = notify_events.send(event);
                }
                Ok(())
            },
            agent_client_protocol::on_receive_notification!(),
        )
        .on_receive_request(
            async move |request: RequestPermissionRequest, responder, _cx| {
                // The person answers in their own time, so the responder waits
                // in `pending` and the dispatch loop goes on. Cancelled means
                // "no"; dropping the responder would answer with an error.
                let request_id = next_request.fetch_add(1, Ordering::Relaxed);
                let options: Vec<PermissionOptionView> = request
                    .options
                    .iter()
                    .map(|o| PermissionOptionView {
                        id: o.option_id.0.to_string(),
                        name: o.name.clone(),
                        kind: kind_words(&o.kind),
                    })
                    .collect();
                let answer: Answerer = Box::new(move |choice: Option<String>| {
                    let outcome = match choice {
                        Some(id) => {
                            RequestPermissionOutcome::Selected(SelectedPermissionOutcome::new(id))
                        }
                        None => RequestPermissionOutcome::Cancelled,
                    };
                    let _ = responder.respond(RequestPermissionResponse::new(outcome));
                });
                permission_pending
                    .lock()
                    .unwrap()
                    .insert(request_id, answer);
                let fields = &request.tool_call.fields;
                let _ = permission_events.send(Event::Permission {
                    request_id,
                    tool_call_id: request.tool_call.tool_call_id.0.to_string(),
                    title: fields.title.clone(),
                    tool_kind: fields.kind.as_ref().map(tool_kind_words),
                    input: fields.raw_input.clone(),
                    options,
                });
                Ok(())
            },
            agent_client_protocol::on_receive_request!(),
        )
        .connect_with(agent, |cx: ConnectionTo<Agent>| async move {
            let version = env!("CARGO_PKG_VERSION");
            let init = cx
                .send_request(
                    InitializeRequest::new(ProtocolVersion::V1)
                        .client_info(Implementation::new("whity-desktop", version)),
                )
                .block_task()
                .await?;
            // The briefing is appended to the agent's own; an agent that takes
            // none (ACP v1 leaves it optional) simply works without it.
            let prompt = system_prompt
                .map(|text| SystemPrompt::new(vec![ContentBlock::Text(TextContent::new(text))]));
            // An earlier conversation is taken up again through session/load
            // when the agent can; the agent replays it as updates first. An
            // agent that can't, or a load that fails, starts afresh.
            let mut resumed = false;
            let loaded = match resume.filter(|_| init.agent_capabilities.load_session) {
                Some(earlier) => {
                    let request = LoadSessionRequest::new(earlier.clone(), cwd.clone())
                        .mcp_servers(servers.clone());
                    match cx.send_request(request).block_task().await {
                        Ok(_) => {
                            resumed = true;
                            Some(earlier)
                        }
                        Err(e) if e.code == ErrorCode::AUTH_REQUIRED => {
                            return auth_needed(&events, &init)
                        }
                        Err(_) => None,
                    }
                }
                None => None,
            };
            let session_id = match loaded {
                Some(earlier) => agent_client_protocol::v1::schema::SessionId::from(earlier),
                None => {
                    let session = match cx
                        .send_request(
                            NewSessionRequest::new(cwd)
                                .mcp_servers(servers)
                                .system_prompt(prompt),
                        )
                        .block_task()
                        .await
                    {
                        Ok(session) => session,
                        Err(e) if e.code == ErrorCode::AUTH_REQUIRED => {
                            return auth_needed(&events, &init)
                        }
                        Err(e) => return Err(e),
                    };
                    session.session_id
                }
            };
            let _ = events.send(Event::Ready {
                session_id: session_id.0.to_string(),
                agent: init
                    .agent_info
                    .as_ref()
                    .map(|a| format!("{} {}", a.name, a.version)),
                resumed,
            });

            let mut turn: Option<tokio::task::JoinHandle<()>> = None;
            while let Some(command) = commands.recv().await {
                match command {
                    Command::Prompt(text) => {
                        let cx = cx.clone();
                        let events = events.clone();
                        let session_id = session_id.clone();
                        turn = Some(tokio::spawn(async move {
                            let request = PromptRequest::new(
                                session_id,
                                vec![ContentBlock::Text(TextContent::new(text))],
                            );
                            let event = match cx.send_request(request).block_task().await {
                                Ok(response) => Event::Stopped {
                                    reason: stop_words(&response.stop_reason),
                                },
                                Err(e) => Event::Failed {
                                    message: e.to_string(),
                                },
                            };
                            let _ = events.send(event);
                        }));
                    }
                    Command::Cancel => {
                        cx.send_notification(CancelNotification::new(session_id.clone()))?;
                    }
                    Command::Answer {
                        request_id,
                        option_id,
                    } => {
                        let answer = pending.lock().unwrap().remove(&request_id);
                        if let Some(answer) = answer {
                            answer(option_id);
                        }
                    }
                    Command::Close => break,
                }
            }
            if let Some(turn) = turn.take() {
                turn.abort();
            }
            // Whatever is still waiting is refused, so the agent is not left hanging.
            let waiting: Vec<Answerer> = pending.lock().unwrap().drain().map(|(_, a)| a).collect();
            for answer in waiting {
                answer(None);
            }
            let _ = events.send(Event::Closed);
            Ok(())
        })
        .await;
    outcome.map_err(|e| e.to_string())
}

/// The agent wants a sign-in first: say so in its words and end.
fn auth_needed(
    events: &mpsc::UnboundedSender<Event>,
    init: &agent_client_protocol::v1::schema::InitializeResponse,
) -> Result<(), agent_client_protocol::Error> {
    let methods = init
        .auth_methods
        .iter()
        .map(|m| m.name().to_string())
        .collect();
    let _ = events.send(Event::NeedsSignIn { methods });
    let _ = events.send(Event::Closed);
    Ok(())
}

/// The event for a session update the app shows; `None` for the ones it does not.
pub fn event_of(update: SessionUpdate) -> Option<Event> {
    match update {
        SessionUpdate::AgentMessageChunk(chunk) => {
            text_of(&chunk.content).map(|text| Event::Text { text })
        }
        SessionUpdate::AgentThoughtChunk(chunk) => {
            text_of(&chunk.content).map(|text| Event::Thought { text })
        }
        SessionUpdate::ToolCall(call) => Some(Event::ToolCall {
            id: call.tool_call_id.0.to_string(),
            title: call.title.clone(),
            tool_kind: tool_kind_words(&call.kind),
            status: status_words(&call.status),
            name: call.name.clone(),
            input: call.raw_input.clone(),
        }),
        SessionUpdate::ToolCallUpdate(update) => Some(Event::ToolCallUpdate {
            id: update.tool_call_id.0.to_string(),
            status: update.fields.status.as_ref().map(status_words),
            title: update.fields.title.clone(),
            content: update
                .fields
                .content
                .as_deref()
                .unwrap_or(&[])
                .iter()
                .map(content_view)
                .collect(),
            output: update.fields.raw_output.clone(),
        }),
        SessionUpdate::Plan(plan) => Some(Event::Plan {
            entries: plan
                .entries
                .iter()
                .map(|e| PlanEntryView {
                    content: e.content.clone(),
                    status: format!("{:?}", e.status).to_lowercase(),
                })
                .collect(),
        }),
        SessionUpdate::CurrentModeUpdate(mode) => Some(Event::Mode {
            mode: mode.current_mode_id.0.to_string(),
        }),
        _ => None,
    }
}

fn text_of(block: &ContentBlock) -> Option<String> {
    match block {
        ContentBlock::Text(text) => Some(text.text.clone()),
        _ => None,
    }
}

fn content_view(content: &ToolCallContent) -> ToolContentView {
    match content {
        ToolCallContent::Content(c) => match &c.content {
            ContentBlock::Text(text) => ToolContentView::Text {
                text: text.text.clone(),
            },
            _ => ToolContentView::Other,
        },
        ToolCallContent::Diff(diff) => ToolContentView::Diff {
            path: diff.path.display().to_string(),
            old_text: diff.old_text.clone(),
            new_text: diff.new_text.clone(),
        },
        _ => ToolContentView::Other,
    }
}

fn kind_words(kind: &PermissionOptionKind) -> String {
    match kind {
        PermissionOptionKind::AllowOnce => "allow_once",
        PermissionOptionKind::AllowAlways => "allow_always",
        PermissionOptionKind::RejectOnce => "reject_once",
        PermissionOptionKind::RejectAlways => "reject_always",
        _ => "other",
    }
    .to_string()
}

fn tool_kind_words(kind: &ToolKind) -> String {
    match kind {
        ToolKind::Read => "read",
        ToolKind::Edit => "edit",
        ToolKind::Delete => "delete",
        ToolKind::Move => "move",
        ToolKind::Search => "search",
        ToolKind::Execute => "execute",
        ToolKind::Think => "think",
        ToolKind::Fetch => "fetch",
        ToolKind::SwitchMode => "switch_mode",
        ToolKind::Other => "other",
        _ => "other",
    }
    .to_string()
}

fn status_words(status: &ToolCallStatus) -> String {
    match status {
        ToolCallStatus::Pending => "pending",
        ToolCallStatus::InProgress => "in_progress",
        ToolCallStatus::Completed => "completed",
        ToolCallStatus::Failed => "failed",
        _ => "other",
    }
    .to_string()
}

fn stop_words(reason: &StopReason) -> String {
    match reason {
        StopReason::EndTurn => "end_turn",
        StopReason::MaxTokens => "max_tokens",
        StopReason::MaxTurnRequests => "max_turn_requests",
        StopReason::Refusal => "refusal",
        StopReason::Cancelled => "cancelled",
        _ => "other",
    }
    .to_string()
}
