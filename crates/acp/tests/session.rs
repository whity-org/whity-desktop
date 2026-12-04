//! The client against a fake agent that speaks ACP v1 in process: the session
//! is made with Whity's server alone, text and tool calls arrive as events, a
//! permission request waits for the app's answer, cancel ends a turn, an
//! agent that wants a sign-in says so, and an earlier conversation is taken
//! up again with its history replayed first.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use agent_client_protocol::v1::schema::{
    AgentCapabilities, AuthMethod, AuthMethodAgent, CancelNotification, ContentBlock, ContentChunk,
    InitializeRequest, InitializeResponse, LoadSessionRequest, LoadSessionResponse,
    NewSessionRequest, NewSessionResponse, PermissionOption, PermissionOptionKind, PromptRequest,
    PromptResponse, RequestPermissionOutcome, RequestPermissionRequest, SessionNotification,
    SessionUpdate, StopReason, TextContent, ToolCall, ToolCallStatus, ToolCallUpdate,
    ToolCallUpdateFields, ToolKind,
};
use agent_client_protocol::{Agent, Channel, Error};
use tokio::sync::mpsc;
use whity_acp::{Command, Event, WhityServer};

const TIMEOUT: Duration = Duration::from_secs(10);

/// What the fake agent saw, for the assertions.
#[derive(Default)]
struct Seen {
    mcp_servers: Vec<serde_json::Value>,
    cancelled: bool,
    loaded: Option<String>,
}

/// A fake agent: answers initialize, session/new and session/load, and on a
/// prompt streams a text chunk, a tool call, asks permission for it, and ends
/// the turn with the answer in the tool call's output.
fn start_fake_agent(seen: Arc<Mutex<Seen>>, needs_sign_in: bool) -> Channel {
    let (ours, theirs) = Channel::duplex();
    let seen_sessions = seen.clone();
    let seen_cancel = seen.clone();
    let seen_load = seen.clone();
    tokio::spawn(async move {
        let _ = Agent
            .v1()
            .name("fake-agent")
            .on_receive_request(
                async move |request: InitializeRequest, responder, _cx| {
                    let mut response = InitializeResponse::new(request.protocol_version)
                        .agent_capabilities(AgentCapabilities::new().load_session(true));
                    if needs_sign_in {
                        response = response.auth_methods(vec![AuthMethod::Agent(
                            AuthMethodAgent::new("login", "Sign in with the CLI"),
                        )]);
                    }
                    responder.respond(response)
                },
                agent_client_protocol::on_receive_request!(),
            )
            .on_receive_request(
                async move |request: NewSessionRequest, responder, _cx| {
                    seen_sessions.lock().unwrap().mcp_servers = request
                        .mcp_servers
                        .iter()
                        .map(|s| serde_json::to_value(s).unwrap())
                        .collect();
                    if needs_sign_in {
                        return responder.respond_with_result(Err(Error::auth_required()));
                    }
                    responder.respond(NewSessionResponse::new("sess-1"))
                },
                agent_client_protocol::on_receive_request!(),
            )
            .on_receive_request(
                async move |request: LoadSessionRequest, responder, cx| {
                    // The earlier conversation comes back as updates, then the answer.
                    seen_load.lock().unwrap().loaded = Some(request.session_id.0.to_string());
                    let _ = cx.send_notification(SessionNotification::new(
                        request.session_id.clone(),
                        SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::Text(
                            TextContent::new("Earlier: You said: hello"),
                        ))),
                    ));
                    responder.respond(LoadSessionResponse::new())
                },
                agent_client_protocol::on_receive_request!(),
            )
            .on_receive_notification(
                async move |_cancel: CancelNotification, _cx| {
                    seen_cancel.lock().unwrap().cancelled = true;
                    Ok(())
                },
                agent_client_protocol::on_receive_notification!(),
            )
            .on_receive_request(
                async move |request: PromptRequest, responder, cx| {
                    // The turn runs beside the dispatch loop, so the agent can
                    // ask the client something and wait for the answer.
                    tokio::spawn(async move {
                        let sid = request.session_id.clone();
                        let text = match &request.prompt[0] {
                            ContentBlock::Text(t) => t.text.clone(),
                            _ => String::new(),
                        };
                        let _ = cx.send_notification(SessionNotification::new(
                            sid.clone(),
                            SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::Text(
                                TextContent::new(format!("You said: {text}")),
                            ))),
                        ));
                        if text.contains("slow") {
                            tokio::time::sleep(Duration::from_secs(30)).await;
                        }
                        let call = ToolCall::new("call-1", "Look up the customer")
                            .kind(ToolKind::Read)
                            .status(ToolCallStatus::Pending)
                            .raw_input(serde_json::json!({"operation": "contacts.find"}));
                        let _ = cx.send_notification(SessionNotification::new(
                            sid.clone(),
                            SessionUpdate::ToolCall(call),
                        ));
                        let asked = cx
                            .send_request(RequestPermissionRequest::new(
                                sid.clone(),
                                ToolCallUpdate::new(
                                    "call-1",
                                    ToolCallUpdateFields::new().title("Look up the customer"),
                                ),
                                vec![
                                    PermissionOption::new("yes", "Allow", PermissionOptionKind::AllowOnce),
                                    PermissionOption::new("no", "Refuse", PermissionOptionKind::RejectOnce),
                                ],
                            ))
                            .block_task()
                            .await;
                        let allowed = matches!(asked, Ok(r) if matches!(&r.outcome, RequestPermissionOutcome::Selected(s) if s.option_id.0.as_ref() == "yes"));
                        let fields = ToolCallUpdateFields::new()
                            .status(if allowed {
                                ToolCallStatus::Completed
                            } else {
                                ToolCallStatus::Failed
                            })
                            .raw_output(serde_json::json!({"allowed": allowed}));
                        let _ = cx.send_notification(SessionNotification::new(
                            sid,
                            SessionUpdate::ToolCallUpdate(ToolCallUpdate::new("call-1", fields)),
                        ));
                        let _ = responder.respond(PromptResponse::new(StopReason::EndTurn));
                    });
                    Ok(())
                },
                agent_client_protocol::on_receive_request!(),
            )
            .connect_to(theirs)
            .await;
    });
    ours
}

struct Harness {
    events: mpsc::UnboundedReceiver<Event>,
    commands: mpsc::Sender<Command>,
    seen: Arc<Mutex<Seen>>,
    run: tokio::task::JoinHandle<Result<(), String>>,
}

fn start(needs_sign_in: bool) -> Harness {
    start_with(needs_sign_in, None)
}

fn start_with(needs_sign_in: bool, resume: Option<&str>) -> Harness {
    let seen = Arc::new(Mutex::new(Seen::default()));
    let transport = start_fake_agent(seen.clone(), needs_sign_in);
    let (event_tx, events) = mpsc::unbounded_channel();
    let (commands, command_rx) = mpsc::channel(8);
    let server = WhityServer {
        command: PathBuf::from("/apps/whity-desktop"),
        args: vec!["mcp".into(), "--connection".into(), "c1".into()],
    };
    let run = tokio::spawn(whity_acp::run(
        transport,
        PathBuf::from("/work"),
        vec![server.mcp_server()],
        Some("Use whity tools.".to_string()),
        resume.map(str::to_string),
        event_tx,
        command_rx,
    ));
    Harness {
        events,
        commands,
        seen,
        run,
    }
}

async fn next(events: &mut mpsc::UnboundedReceiver<Event>) -> Event {
    tokio::time::timeout(TIMEOUT, events.recv())
        .await
        .expect("an event in time")
        .expect("the session is open")
}

/// Events until one matches, which is returned.
async fn until(
    events: &mut mpsc::UnboundedReceiver<Event>,
    matches: impl Fn(&Event) -> bool,
) -> Event {
    loop {
        let event = next(events).await;
        if matches(&event) {
            return event;
        }
    }
}

#[tokio::test]
async fn a_turn_streams_text_a_tool_call_and_waits_for_the_persons_answer() {
    let mut h = start(false);
    let ready = next(&mut h.events).await;
    assert!(
        matches!(ready, Event::Ready { ref session_id, resumed: false, .. } if session_id == "sess-1"),
        "{ready:?}"
    );
    {
        let seen = h.seen.lock().unwrap();
        assert_eq!(seen.mcp_servers.len(), 1, "Whity's server and no other");
        assert_eq!(seen.mcp_servers[0]["name"], "whity");
    }

    h.commands
        .send(Command::Prompt("hello".into()))
        .await
        .unwrap();
    assert_eq!(
        next(&mut h.events).await,
        Event::Text {
            text: "You said: hello".into()
        }
    );
    let call = next(&mut h.events).await;
    assert!(
        matches!(call, Event::ToolCall { ref id, ref tool_kind, ref status, .. } if id == "call-1" && tool_kind == "read" && status == "pending"),
        "{call:?}"
    );
    let asked = next(&mut h.events).await;
    let Event::Permission {
        request_id,
        options,
        ..
    } = asked
    else {
        panic!("expected a permission request, got {asked:?}");
    };
    assert_eq!(options.len(), 2);
    assert_eq!(options[0].kind, "allow_once");

    h.commands
        .send(Command::Answer {
            request_id,
            option_id: Some("yes".into()),
        })
        .await
        .unwrap();
    let done = next(&mut h.events).await;
    assert!(
        matches!(done, Event::ToolCallUpdate { ref id, ref status, ref output, .. } if id == "call-1" && status.as_deref() == Some("completed") && output.as_ref().map(|o| o["allowed"] == true).unwrap_or(false)),
        "{done:?}"
    );
    assert_eq!(
        next(&mut h.events).await,
        Event::Stopped {
            reason: "end_turn".into()
        }
    );

    h.commands.send(Command::Close).await.unwrap();
    assert_eq!(next(&mut h.events).await, Event::Closed);
    tokio::time::timeout(TIMEOUT, h.run)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn refusing_a_permission_fails_the_tool_call() {
    let mut h = start(false);
    next(&mut h.events).await;
    h.commands
        .send(Command::Prompt("hello".into()))
        .await
        .unwrap();
    let asked = until(&mut h.events, |e| matches!(e, Event::Permission { .. })).await;
    let Event::Permission { request_id, .. } = asked else {
        unreachable!()
    };
    h.commands
        .send(Command::Answer {
            request_id,
            option_id: None,
        })
        .await
        .unwrap();
    let done = until(&mut h.events, |e| matches!(e, Event::ToolCallUpdate { .. })).await;
    assert!(
        matches!(done, Event::ToolCallUpdate { ref status, .. } if status.as_deref() == Some("failed")),
        "{done:?}"
    );
    h.commands.send(Command::Close).await.unwrap();
}

#[tokio::test]
async fn cancel_reaches_the_agent_and_close_refuses_what_still_waits() {
    let mut h = start(false);
    next(&mut h.events).await;
    h.commands
        .send(Command::Prompt("slow please".into()))
        .await
        .unwrap();
    until(&mut h.events, |e| matches!(e, Event::Text { .. })).await;
    h.commands.send(Command::Cancel).await.unwrap();
    tokio::time::timeout(TIMEOUT, async {
        loop {
            if h.seen.lock().unwrap().cancelled {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the cancel notification reached the agent");
    h.commands.send(Command::Close).await.unwrap();
    let closed = until(&mut h.events, |e| matches!(e, Event::Closed)).await;
    assert_eq!(closed, Event::Closed);
}

#[tokio::test]
async fn an_agent_that_needs_a_sign_in_says_so_and_the_session_ends() {
    let mut h = start(true);
    let event = next(&mut h.events).await;
    assert_eq!(
        event,
        Event::NeedsSignIn {
            methods: vec!["Sign in with the CLI".into()]
        },
        "the method's words for a person, not its id"
    );
    assert_eq!(next(&mut h.events).await, Event::Closed);
    tokio::time::timeout(TIMEOUT, h.run)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn an_earlier_conversation_is_taken_up_again_and_replayed_first() {
    let mut h = start_with(false, Some("sess-old"));
    let replay = next(&mut h.events).await;
    assert_eq!(
        replay,
        Event::Text {
            text: "Earlier: You said: hello".into()
        },
        "history comes before ready"
    );
    let ready = next(&mut h.events).await;
    assert!(
        matches!(ready, Event::Ready { ref session_id, resumed: true, .. } if session_id == "sess-old"),
        "{ready:?}"
    );
    assert_eq!(h.seen.lock().unwrap().loaded.as_deref(), Some("sess-old"));
    h.commands.send(Command::Close).await.unwrap();
    assert_eq!(
        until(&mut h.events, |e| matches!(e, Event::Closed)).await,
        Event::Closed
    );
}
