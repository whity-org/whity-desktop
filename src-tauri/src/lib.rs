//! whity-agent's native side. The webview only calls the commands below; every
//! network request, token, keychain entry, file write and tool command stays
//! in Rust. No command takes a file path or a command line from the webview.

mod agents;
mod bridge;
mod config_writer;
mod connections;
mod desktop;
mod device;
mod linking;
mod loopback;
mod oauth;
mod php;
mod plugins;
mod store;
mod sync;
mod tools;
mod updates;

use connections::{ConnectionView, Connections};
use linking::{Linker, Proposal, ToolView};
use std::path::PathBuf;
use std::time::Duration;
use store::{OsKeychain, StateFile};
use tauri::{Manager, WindowEvent};
use tauri_plugin_autostart::ManagerExt as _;
use tauri_plugin_deep_link::DeepLinkExt as _;
use tauri_plugin_opener::OpenerExt;

#[tauri::command]
fn list_connections(connections: tauri::State<'_, Connections>) -> Vec<ConnectionView> {
    connections.list()
}

#[tauri::command]
async fn sign_in(
    app: tauri::AppHandle,
    connections: tauri::State<'_, Connections>,
    address: String,
) -> Result<ConnectionView, String> {
    connections
        .sign_in(&address, |url| {
            app.opener()
                .open_url(url.as_str(), None::<&str>)
                .map_err(|e| e.to_string())
        })
        .await
}

/// The agents the person granted in a workspace. Nothing for an agent's own sign-in.
#[tauri::command]
async fn list_granted_agents(
    connections: tauri::State<'_, Connections>,
    connection: String,
    language: String,
) -> Result<Vec<bridge::GrantedAgent>, String> {
    let (_, resource, _) = connections
        .workspace(&connection)
        .ok_or("not signed in to that workspace")?;
    let language = if language == "ar" { "ar" } else { "en" };
    bridge::granted_agents(&connections, &connection, &resource, language).await
}

/// Sign in as one of the workspace's agents, in the browser.
#[tauri::command]
async fn sign_in_agent(
    app: tauri::AppHandle,
    connections: tauri::State<'_, Connections>,
    connection: String,
    slug: String,
) -> Result<ConnectionView, String> {
    connections
        .sign_in_agent(&connection, &slug, |url| {
            app.opener()
                .open_url(url.as_str(), None::<&str>)
                .map_err(|e| e.to_string())
        })
        .await
}

#[tauri::command]
fn sign_out(connections: tauri::State<'_, Connections>, id: String) -> Result<(), String> {
    connections.update_state(|state| state.links.retain(|l| l.connection != id))?;
    connections.sign_out(&id)
}

/// The sign-in providers a workspace offers, for enrolling this computer.
#[tauri::command]
async fn list_sign_in_providers(
    connections: tauri::State<'_, Connections>,
    connection: String,
) -> Result<Vec<device::Provider>, String> {
    connections.sign_in_providers(&connection).await
}

/// Enrol this computer with the workspace's core, in the browser (ADR 0001, 5).
#[tauri::command]
async fn enrol_device(
    app: tauri::AppHandle,
    connections: tauri::State<'_, Connections>,
    connection: String,
    provider: String,
) -> Result<device::Enrolment, String> {
    connections
        .enrol_device(&connection, &provider, |url| {
            app.opener()
                .open_url(url.as_str(), None::<&str>)
                .map_err(|e| e.to_string())
        })
        .await
}

/// The workspace to enrol in, when the person belongs to several.
#[tauri::command]
async fn choose_device_workspace(
    connections: tauri::State<'_, Connections>,
    connection: String,
    tenant_id: i64,
) -> Result<device::DeviceView, String> {
    connections.choose_workspace(&connection, tenant_id).await
}

/// This computer's enrolment in each workspace, with the offline lock as of now.
#[tauri::command]
fn list_devices(connections: tauri::State<'_, Connections>) -> Vec<device::DeviceView> {
    connections.devices()
}

/// This computer's enrolment in one workspace, or none.
#[tauri::command]
fn device_status(
    connections: tauri::State<'_, Connections>,
    connection: String,
) -> Option<device::DeviceView> {
    connections.device(&connection)
}

/// Take this computer out of a workspace's device list and forget its credential.
#[tauri::command]
async fn forget_device(
    connections: tauri::State<'_, Connections>,
    connection: String,
) -> Result<(), String> {
    connections.forget_device(&connection).await
}

/// Make this computer's plugins the workspace's: core's catalogue with the
/// device token, verified against the keys pinned in the app, then the PHP
/// host reloads when anything changed. Runs on a worker thread.
async fn reconcile_plugins(
    connections: &Connections,
    php: &php::PhpHost,
    reports: &plugins::SyncReports,
    connection: &str,
) -> Result<plugins::SyncReport, String> {
    let outcome = async {
        let token = connections.device_access_token(connection).await?;
        let origin = connections.origin_of(connection)?;
        let root = php.plugins_root().ok_or("the PHP runtime isn't running")?;
        let data = php.data_dir().ok_or("the PHP runtime isn't running")?;
        let connection_id = connection.to_string();
        tokio::task::spawn_blocking(move || -> Result<(plugins::SyncReport, bool), String> {
            let source = plugins::CoreSource::new(origin, token)?;
            let trust = whity_plugins::Trust::new(whity_plugins::TrustedKeys::pinned())
                .with_state_file(&data.join("plugin-revocations.json"));
            if let Ok(Some(envelope)) = source.revocations() {
                // A replay or a list for other keys changes nothing here.
                let _ = trust.apply_revocation_list(&envelope);
            }
            let installer = whity_plugins::Installer::new(&root, &trust);
            let installed_before = installer.installed().map_err(|e| e.to_string())?.len();
            let reconciler = whity_plugins::Reconciler::new(installer);
            let outcome = reconciler.run(&source)?;
            let installed = whity_plugins::Installer::new(&root, &trust)
                .installed()
                .map(|list| list.len())
                .unwrap_or(installed_before);
            Ok((
                plugins::report_of(&connection_id, &outcome, installed),
                outcome.changed(),
            ))
        })
        .await
        .map_err(|e| e.to_string())?
    }
    .await;
    let report = match outcome {
        Ok((report, changed)) => {
            if changed {
                php.restart();
            }
            report
        }
        Err(error) => plugins::SyncReport {
            connection: connection.to_string(),
            at: plugins::now_secs(),
            installed: 0,
            changed: vec![],
            failed: vec![],
            error: Some(error),
        },
    };
    reports
        .0
        .lock()
        .unwrap()
        .insert(connection.to_string(), report.clone());
    Ok(report)
}

/// Sync this computer's plugins with the workspace now.
#[tauri::command]
async fn sync_plugins(
    connections: tauri::State<'_, Connections>,
    php: tauri::State<'_, php::PhpHost>,
    reports: tauri::State<'_, plugins::SyncReports>,
    connection: String,
) -> Result<plugins::SyncReport, String> {
    reconcile_plugins(&connections, &php, &reports, &connection).await
}

/// The last plugin sync for a workspace, if one ran since the app started.
#[tauri::command]
fn plugin_sync_status(
    reports: tauri::State<'_, plugins::SyncReports>,
    connection: String,
) -> Option<plugins::SyncReport> {
    reports.0.lock().unwrap().get(&connection).cloned()
}

/// Carry plugin data both ways between this computer's PHP host and the
/// workspace (ADR 0001, decision 4). Runs on a worker thread; the device
/// token stays in Rust.
async fn relay_data(
    connections: &Connections,
    php: &php::PhpHost,
    reports: &sync::DataSyncReports,
    connection: &str,
) -> Result<sync::DataSyncReport, String> {
    let outcome = async {
        let token = connections.device_access_token(connection).await?;
        let origin = connections.origin_of(connection)?;
        let port = php.port().ok_or("the PHP runtime isn't running")?;
        let data = php.data_dir().ok_or("the PHP runtime isn't running")?;
        let connection_id = connection.to_string();
        tokio::task::spawn_blocking(move || sync::run(&connection_id, origin, token, port, &data))
            .await
            .map_err(|e| e.to_string())?
    }
    .await;
    let report = match outcome {
        Ok(report) => report,
        Err(error) => sync::DataSyncReport::failed(connection, error),
    };
    reports
        .0
        .lock()
        .unwrap()
        .insert(connection.to_string(), report.clone());
    Ok(report)
}

/// Sync this computer's plugin data with the workspace now.
#[tauri::command]
async fn sync_data(
    connections: tauri::State<'_, Connections>,
    php: tauri::State<'_, php::PhpHost>,
    reports: tauri::State<'_, sync::DataSyncReports>,
    connection: String,
) -> Result<sync::DataSyncReport, String> {
    relay_data(&connections, &php, &reports, &connection).await
}

/// The last data sync for a workspace, if one ran since the app started.
#[tauri::command]
fn data_sync_status(
    reports: tauri::State<'_, sync::DataSyncReports>,
    connection: String,
) -> Option<sync::DataSyncReport> {
    reports.0.lock().unwrap().get(&connection).cloned()
}

/// The rows both this computer and the workspace changed, waiting for a person.
#[tauri::command]
fn list_sync_conflicts(
    php: tauri::State<'_, php::PhpHost>,
    connection: String,
) -> Result<Vec<sync::ConflictView>, String> {
    let data = php.data_dir().ok_or("the PHP runtime isn't running")?;
    sync::list_conflicts(&data, &connection)
}

/// Settle one parked row the way the person decided, on both ends.
#[tauri::command]
async fn resolve_sync_conflict(
    connections: tauri::State<'_, Connections>,
    php: tauri::State<'_, php::PhpHost>,
    connection: String,
    resource: String,
    client_uuid: String,
    choice: sync::ChoiceInput,
) -> Result<&'static str, String> {
    let token = connections.device_access_token(&connection).await?;
    let origin = connections.origin_of(&connection)?;
    let port = php.port().ok_or("the PHP runtime isn't running")?;
    let data = php.data_dir().ok_or("the PHP runtime isn't running")?;
    tokio::task::spawn_blocking(move || {
        sync::resolve(
            &connection,
            origin,
            token,
            port,
            &data,
            &resource,
            &client_uuid,
            choice.into(),
        )
    })
    .await
    .map_err(|e| e.to_string())?
}

/// The AI tools found on this computer, and the workspaces each is connected to.
#[tauri::command]
fn list_tools(
    connections: tauri::State<'_, Connections>,
    linker: tauri::State<'_, Linker>,
) -> Vec<ToolView> {
    linker.tools(&connections.state())
}

/// What connecting a tool to a workspace would do, for the person to review. Changes nothing.
#[tauri::command]
fn plan_connect(
    connections: tauri::State<'_, Connections>,
    linker: tauri::State<'_, Linker>,
    tool: String,
    connection: String,
) -> Result<Proposal, String> {
    let (host, url, persisted) = connections
        .workspace(&connection)
        .ok_or("not signed in to that workspace")?;
    linker.plan(&tool, &host, &url, persisted.then_some(connection.as_str()))
}

/// Do it. The plan is made again here; for a file edit, `approved_hash` is the
/// hash of the text the person reviewed, and nothing is written if the file
/// has changed since.
#[tauri::command]
async fn connect_tool(
    connections: tauri::State<'_, Connections>,
    linker: tauri::State<'_, Linker>,
    tool: String,
    connection: String,
    approved_hash: Option<String>,
) -> Result<(), String> {
    let (host, url, persisted) = connections
        .workspace(&connection)
        .ok_or("not signed in to that workspace")?;
    let proposal = linker.plan(&tool, &host, &url, persisted.then_some(connection.as_str()))?;
    if let Proposal::File { plan, .. } = &proposal {
        if approved_hash.as_deref() != Some(plan.before_hash.as_str()) {
            return Err(
                "the file changed since you reviewed it; nothing was written. Review it again."
                    .into(),
            );
        }
    }
    let link = linker.connect(&tool, &connection, &proposal).await?;
    connections.update_state(|state| {
        state
            .links
            .retain(|l| !(l.tool == tool && l.connection == connection));
        state.links.push(link);
    })
}

#[tauri::command]
async fn disconnect_tool(
    connections: tauri::State<'_, Connections>,
    linker: tauri::State<'_, Linker>,
    tool: String,
    connection: String,
) -> Result<(), String> {
    let link = connections
        .state()
        .links
        .into_iter()
        .find(|l| l.tool == tool && l.connection == connection)
        .ok_or("not connected by whity-agent")?;
    linker.disconnect(&link).await?;
    connections.update_state(|state| {
        state
            .links
            .retain(|l| !(l.tool == tool && l.connection == connection))
    })
}

#[tauri::command]
fn restore_tool(
    connections: tauri::State<'_, Connections>,
    linker: tauri::State<'_, Linker>,
    tool: String,
    connection: String,
) -> Result<(), String> {
    let link = connections
        .state()
        .links
        .into_iter()
        .find(|l| l.tool == tool && l.connection == connection)
        .ok_or("not connected by whity-agent")?;
    linker.restore(&link)?;
    connections.update_state(|state| {
        state
            .links
            .retain(|l| !(l.tool == tool && l.connection == connection))
    })
}

/// The path a tool's config can run this app by. An AppImage runs from a temporary
/// mount that's gone next time, and says where the real file is in `APPIMAGE`.
fn own_executable() -> Option<PathBuf> {
    std::env::var_os("APPIMAGE")
        .map(PathBuf::from)
        .or_else(|| std::env::current_exe().ok())
}

/// See [`tools::with_usual_dirs`]. Windows apps get the full PATH already.
fn add_usual_dirs_to_path() {
    if cfg!(windows) {
        return;
    }
    let path = std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).collect())
        .unwrap_or_default();
    let home = std::env::var_os("HOME").map(PathBuf::from);
    if let Ok(joined) = std::env::join_paths(tools::with_usual_dirs(path, home.as_deref())) {
        // During setup, before the app starts any thread of its own that reads it.
        std::env::set_var("PATH", joined);
    }
}

/// The agents this computer can start: the three built in and the registry.
#[tauri::command]
fn list_agents(
    app: tauri::AppHandle,
    linker: tauri::State<'_, Linker>,
) -> Result<Vec<whity_acp::AgentInfo>, String> {
    let data = app.path().app_data_dir().map_err(|e| e.to_string())?;
    Ok(agents::list(&linker.env, &data))
}

/// Start a conversation with an agent about a workspace. The agent runs as a
/// subprocess with Whity's server as its only MCP server; its words arrive as
/// `agent:event` with the id returned here.
#[tauri::command]
fn start_agent_session(
    app: tauri::AppHandle,
    connections: tauri::State<'_, Connections>,
    linker: tauri::State<'_, Linker>,
    sessions: tauri::State<'_, agents::Sessions>,
    agent: String,
    connection: String,
    thread: Option<String>,
) -> Result<agents::Started, String> {
    let (_, _, persisted) = connections
        .workspace(&connection)
        .ok_or("not signed in to that workspace")?;
    if !persisted {
        return Err("this workspace's sign-in isn't in your computer's keychain".into());
    }
    let executable = linker
        .executable
        .clone()
        .ok_or("can't find Whity Desktop's own program")?;
    let data = app.path().app_data_dir().map_err(|e| e.to_string())?;
    let launch = agents::launch_for(&agent, &linker.env, &data)?;
    let server = whity_acp::WhityServer {
        command: executable,
        args: vec!["mcp".into(), "--connection".into(), connection.clone()],
    };
    agents::start(
        &app,
        &sessions,
        launch,
        server,
        &data.join("agents").join("sessions"),
        &agent,
        &connection,
        thread,
    )
}

/// The threads: the inbox, or everything kept.
#[tauri::command]
fn list_threads(
    sessions: tauri::State<'_, agents::Sessions>,
    all: bool,
) -> Result<Vec<whity_threads::Thread>, String> {
    let view = if all {
        whity_threads::View::All
    } else {
        whity_threads::View::Inbox
    };
    sessions
        .store
        .lock()
        .unwrap()
        .list(view, whity_threads::now())
}

/// A thread's records after `after`, oldest first.
#[tauri::command]
fn thread_records(
    sessions: tauri::State<'_, agents::Sessions>,
    thread: String,
    after: i64,
) -> Result<Vec<whity_threads::Record>, String> {
    sessions.store.lock().unwrap().records(&thread, after)
}

#[tauri::command]
fn pin_thread(
    sessions: tauri::State<'_, agents::Sessions>,
    thread: String,
    pinned: bool,
) -> Result<(), String> {
    sessions.store.lock().unwrap().set_pinned(&thread, pinned)
}

/// Hide a thread until `until` (seconds since the Unix epoch), or show it again with none.
#[tauri::command]
fn snooze_thread(
    sessions: tauri::State<'_, agents::Sessions>,
    thread: String,
    until: Option<i64>,
) -> Result<(), String> {
    sessions.store.lock().unwrap().snooze(&thread, until)
}

#[tauri::command]
fn settle_thread(
    sessions: tauri::State<'_, agents::Sessions>,
    thread: String,
) -> Result<(), String> {
    sessions.store.lock().unwrap().settle(&thread)
}

#[tauri::command]
fn reopen_thread(
    sessions: tauri::State<'_, agents::Sessions>,
    thread: String,
) -> Result<(), String> {
    sessions.store.lock().unwrap().reopen(&thread)
}

#[tauri::command]
fn rename_thread(
    sessions: tauri::State<'_, agents::Sessions>,
    thread: String,
    title: String,
) -> Result<(), String> {
    sessions.store.lock().unwrap().rename(&thread, &title)
}

/// Threads whose prompts or answers contain the words.
#[tauri::command]
fn search_threads(
    sessions: tauri::State<'_, agents::Sessions>,
    query: String,
) -> Result<Vec<whity_threads::Hit>, String> {
    sessions.store.lock().unwrap().search(&query, 50)
}

/// A thread as plain text, for the person to keep or paste.
#[tauri::command]
fn export_thread(
    sessions: tauri::State<'_, agents::Sessions>,
    thread: String,
) -> Result<String, String> {
    sessions.store.lock().unwrap().export(&thread)
}

#[tauri::command]
fn delete_thread(
    sessions: tauri::State<'_, agents::Sessions>,
    thread: String,
) -> Result<(), String> {
    sessions.store.lock().unwrap().delete(&thread)
}

/// The person's words for the next turn.
#[tauri::command]
async fn agent_prompt(
    sessions: tauri::State<'_, agents::Sessions>,
    session: String,
    text: String,
) -> Result<(), String> {
    agents::send(&sessions, &session, whity_acp::Command::Prompt(text)).await
}

/// Stop the running turn.
#[tauri::command]
async fn agent_cancel(
    sessions: tauri::State<'_, agents::Sessions>,
    session: String,
) -> Result<(), String> {
    agents::send(&sessions, &session, whity_acp::Command::Cancel).await
}

/// The person's answer to a permission request: an option, or none to refuse.
#[tauri::command]
async fn agent_answer(
    sessions: tauri::State<'_, agents::Sessions>,
    session: String,
    request_id: u64,
    option_id: Option<String>,
) -> Result<(), String> {
    agents::send(
        &sessions,
        &session,
        whity_acp::Command::Answer {
            request_id,
            option_id,
        },
    )
    .await
}

/// End the conversation and let the agent go.
#[tauri::command]
async fn close_agent_session(
    sessions: tauri::State<'_, agents::Sessions>,
    session: String,
) -> Result<(), String> {
    agents::send(&sessions, &session, whity_acp::Command::Close).await
}

/// Look for a newer version and download it, returning its version when it's ready.
#[tauri::command]
async fn check_for_update(
    app: tauri::AppHandle,
    connections: tauri::State<'_, Connections>,
    pending: tauri::State<'_, updates::PendingUpdate>,
) -> Result<Option<updates::Found>, String> {
    updates::check(&app, &connections, &pending).await
}

/// The release channel this device follows.
#[tauri::command]
fn get_update_channel(app: tauri::AppHandle) -> Result<updates::Channel, String> {
    Ok(updates::read_channel(
        &app.path().app_config_dir().map_err(|e| e.to_string())?,
    ))
}

/// Follow stable releases only, or beta ones too.
#[tauri::command]
fn set_update_channel(app: tauri::AppHandle, channel: updates::Channel) -> Result<(), String> {
    updates::write_channel(
        &app.path().app_config_dir().map_err(|e| e.to_string())?,
        channel,
    )
}

#[tauri::command]
fn install_update(
    app: tauri::AppHandle,
    pending: tauri::State<'_, updates::PendingUpdate>,
) -> Result<(), String> {
    updates::install(&app, &pending)
}

/// A workspace address a `whity-agent://` link brought, once.
#[tauri::command]
fn take_connect_link(pending: tauri::State<'_, desktop::PendingLink>) -> Option<String> {
    pending.0.lock().unwrap().take()
}

/// The tray's words, in the language the person chose.
#[tauri::command]
fn set_tray_labels(app: tauri::AppHandle, open: String, quit: String) -> Result<(), String> {
    desktop::set_tray_labels(&app, &open, &quit)
}

#[tauri::command]
fn get_start_at_login(app: tauri::AppHandle) -> Result<bool, String> {
    app.autolaunch().is_enabled().map_err(|e| e.to_string())
}

#[tauri::command]
fn set_start_at_login(app: tauri::AppHandle, enabled: bool) -> Result<(), String> {
    let autostart = app.autolaunch();
    if enabled {
        autostart.enable()
    } else {
        autostart.disable()
    }
    .map_err(|e| e.to_string())
}

/// The workspace's approvals, in the browser: the desktop isn't a second inbox.
#[tauri::command]
fn open_approvals(
    app: tauri::AppHandle,
    connections: tauri::State<'_, Connections>,
    connection: String,
) -> Result<(), String> {
    let (_, resource, _) = connections
        .workspace(&connection)
        .ok_or("not signed in to that workspace")?;
    let url = url::Url::parse(&resource)
        .and_then(|u| u.join("/admin/approvals"))
        .map_err(|e| e.to_string())?;
    app.opener()
        .open_url(url.as_str(), None::<&str>)
        .map_err(|e| e.to_string())
}

/// `whity-agent mcp --connection <id>`: the stdio bridge, with no window. It finds
/// its state where the app keeps it: Tauri's app config dir is the OS config
/// folder and the identifier in tauri.conf.json. Returns the process's exit code.
pub fn run_bridge(args: &[String]) -> i32 {
    let connection = match args {
        [flag, id] if flag == "--connection" => id,
        _ => {
            eprintln!("usage: whity-agent mcp --connection <id>");
            return 2;
        }
    };
    let Some(dir) = dirs::config_dir().map(|d| d.join("dev.whity.agent")) else {
        eprintln!("whity-agent: can't find the config folder");
        return 1;
    };
    let connections = Connections::new(StateFile::new(&dir), Box::new(OsKeychain));
    let Some((_, url, true)) = connections.workspace(connection) else {
        eprintln!("whity-agent: not signed in to that workspace; open Whity Agent and sign in");
        return 1;
    };
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(e) => {
            eprintln!("whity-agent: {e}");
            return 1;
        }
    };
    match runtime.block_on(bridge::Bridge::new(&connections, connection, &url).run()) {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("whity-agent: {e}");
            1
        }
    }
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        // First, as the plugin asks: a second start only hands over its links.
        .plugin(tauri_plugin_single_instance::init(|app, args, _| {
            desktop::show_window(app);
            desktop::handle_links(app, args.iter().map(String::as_str));
        }))
        .plugin(tauri_plugin_deep_link::init())
        .plugin(tauri_plugin_autostart::init(
            tauri_plugin_autostart::MacosLauncher::LaunchAgent,
            Some(vec![desktop::HIDDEN_ARG]),
        ))
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .manage(updates::PendingUpdate::default())
        .manage(desktop::PendingLink::default())
        // Closing the window keeps the app in the tray; Quit there ends it.
        .on_window_event(|window, event| {
            if let WindowEvent::CloseRequested { api, .. } = event {
                api.prevent_close();
                let _ = window.hide();
            }
        })
        .setup(|app| {
            add_usual_dirs_to_path();
            desktop::create_tray(app)?;
            let handle = app.handle().clone();
            app.deep_link().on_open_url(move |event| {
                let links: Vec<String> = event.urls().iter().map(|u| u.to_string()).collect();
                desktop::handle_links(&handle, links.iter().map(String::as_str));
            });
            // Windows and Linux deliver a link to a fresh start as an argument.
            // The installers register the scheme, except for an AppImage.
            #[cfg(target_os = "linux")]
            let _ = app.deep_link().register_all();
            let args: Vec<String> = std::env::args().skip(1).collect();
            desktop::handle_links(app.handle(), args.iter().map(String::as_str));
            if !args.iter().any(|a| a == desktop::HIDDEN_ARG) {
                desktop::show_window(app.handle());
            }
            let dir = app.path().app_config_dir()?;
            app.manage(Connections::new(StateFile::new(&dir), Box::new(OsKeychain)));
            app.manage(Linker {
                env: tools::Environment::current(),
                backups: app.path().app_data_dir()?.join("backups"),
                command_timeout: Duration::from_secs(60),
                executable: own_executable(),
            });
            app.manage(agents::Sessions::open(
                &app.path().app_data_dir()?.join("threads.sqlite"),
            )?);
            // The ACP registry is refreshed once a day, so the list of agents
            // beyond the three built in stays current.
            let registry_dir = app.path().app_data_dir()?;
            tauri::async_runtime::spawn(async move {
                agents::refresh_registry(&registry_dir).await;
            });
            app.manage(php::start(app.handle()));
            app.manage(plugins::SyncReports::default());
            app.manage(sync::DataSyncReports::default());
            // Each enrolled workspace's plugins and plugin data are brought up
            // to date at start, once the PHP host has had a moment to come up,
            // and then every ten minutes. A locked enrolment waits for a sign-in.
            // The app itself is checked first: a plugin package assumes the
            // runtime it was made for, so while a new app waits for a restart
            // the plugins stay as they are.
            let handle = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                let mut wait = Duration::from_secs(5);
                loop {
                    tokio::time::sleep(wait).await;
                    wait = Duration::from_secs(600);
                    let connections = handle.state::<Connections>();
                    let pending = handle.state::<updates::PendingUpdate>();
                    let _ = updates::check(&handle, &connections, &pending).await;
                    if updates::is_pending(&pending) {
                        continue;
                    }
                    let php = handle.state::<php::PhpHost>();
                    let reports = handle.state::<plugins::SyncReports>();
                    let data_reports = handle.state::<sync::DataSyncReports>();
                    for device in connections.devices() {
                        if device.locked {
                            continue;
                        }
                        let _ = reconcile_plugins(&connections, &php, &reports, &device.connection)
                            .await;
                        let _ =
                            relay_data(&connections, &php, &data_reports, &device.connection).await;
                    }
                }
            });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            list_connections,
            list_granted_agents,
            sign_in_agent,
            list_agents,
            start_agent_session,
            agent_prompt,
            agent_cancel,
            agent_answer,
            close_agent_session,
            list_threads,
            thread_records,
            pin_thread,
            snooze_thread,
            settle_thread,
            reopen_thread,
            rename_thread,
            search_threads,
            export_thread,
            delete_thread,
            take_connect_link,
            set_tray_labels,
            get_start_at_login,
            set_start_at_login,
            check_for_update,
            install_update,
            get_update_channel,
            set_update_channel,
            open_approvals,
            sign_in,
            sign_out,
            list_tools,
            plan_connect,
            connect_tool,
            disconnect_tool,
            restore_tool,
            list_sign_in_providers,
            enrol_device,
            choose_device_workspace,
            list_devices,
            device_status,
            forget_device,
            sync_plugins,
            plugin_sync_status,
            sync_data,
            data_sync_status,
            list_sync_conflicts,
            resolve_sync_conflict,
            php::php_host_status,
            php::php_request,
            php::hardware_settings,
            php::set_hardware_decision,
            php::hardware_proposals,
            php::answer_hardware_proposal
        ])
        .build(tauri::generate_context!())
        .expect("error while building whity-agent")
        .run(|app, event| {
            // Quit from the tray or the OS: stop FrankenPHP before the process
            // goes. A hard kill is covered by the Job Object on Windows.
            if let tauri::RunEvent::ExitRequested { .. } = event {
                if let Some(php) = app.try_state::<php::PhpHost>() {
                    php.shutdown();
                }
            }
        });
}
