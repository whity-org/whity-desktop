//! Whity Desktop's side of the Agent Client Protocol (ADR 0002, decision 1).
//!
//! An agent is a subprocess that speaks ACP over its stdin and stdout: Claude
//! Code through `claude-agent-acp`, Codex through `codex-acp`, Antigravity
//! through `agy acp`, and anything in the ACP registry after them. This crate
//! launches one, hands it Whity's MCP server and nothing else at
//! `session/new`, and turns what comes back into plain [`Event`]s the app
//! shows: message text, the agent's thinking, tool calls and their updates,
//! plans, a permission request waiting for a person, the end of a turn. What
//! the app says back goes in as [`Command`]s: a prompt, a cancel, the answer
//! to a permission request, close.
//!
//! The protocol itself comes from Zed's official `agent-client-protocol`
//! library, so a protocol change arrives as a dependency bump and not as a
//! parser rewrite. Nothing here knows about Tauri; the app wires the events
//! to its window and the commands to its threads.
//!
//! What the agent may do is decided by whoever answers the permission request,
//! never here: this crate carries the question and the answer and nothing
//! else. The agent's own sign-in and bill stay its own.

pub mod catalog;
pub mod registry;
pub mod session;

pub use catalog::{AgentInfo, Locate};
pub use session::{run, Command, Event, PermissionOptionView, PlanEntryView, ToolContentView};

use agent_client_protocol::v1::schema::{McpServer, McpServerStdio};
use agent_client_protocol::{AcpAgent, AcpAgentConfig};
use std::path::PathBuf;

/// How to start an agent: the adapter's executable and its arguments. The
/// environment given here is added to the child's; the agent's own sign-in is
/// whatever it keeps for itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentLaunch {
    pub command: PathBuf,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
}

impl AgentLaunch {
    pub fn new(command: impl Into<PathBuf>) -> Self {
        Self {
            command: command.into(),
            args: Vec::new(),
            env: Vec::new(),
        }
    }

    pub fn args<I, S>(mut self, args: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.args.extend(args.into_iter().map(Into::into));
        self
    }

    pub fn env(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.env.push((name.into(), value.into()));
        self
    }

    /// The subprocess transport the library spawns and supervises.
    pub fn agent(&self) -> AcpAgent {
        AcpAgent::new(
            AcpAgentConfig::new(self.command.clone())
                .args(self.args.clone())
                .envs(self.env.clone()),
        )
    }
}

/// Whity's MCP server as the agent is handed it: this app's own executable in
/// bridge mode, with a connection id and never a token. The agent gets this
/// server and no other, so its tools are Whity's and nothing else.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WhityServer {
    pub command: PathBuf,
    pub args: Vec<String>,
}

impl WhityServer {
    /// The name the agent sees the server under; its tools are `whity` tools.
    pub const NAME: &'static str = "whity";

    pub fn mcp_server(&self) -> McpServer {
        McpServer::Stdio(
            McpServerStdio::new(Self::NAME, self.command.clone()).args(self.args.clone()),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_whity_server_is_a_stdio_server_called_whity() {
        let server = WhityServer {
            command: PathBuf::from("/apps/whity-desktop"),
            args: vec!["mcp".into(), "--connection".into(), "c1".into()],
        };
        let json = serde_json::to_value(server.mcp_server()).unwrap();
        assert_eq!(json["name"], "whity");
        assert_eq!(json["args"][0], "mcp");
        assert!(json["env"].as_array().map(|e| e.is_empty()).unwrap_or(true));
    }

    #[test]
    fn a_launch_keeps_its_arguments_and_environment() {
        let launch = AgentLaunch::new("npx")
            .args(["-y", "@agentclientprotocol/codex-acp"])
            .env("CODEX_PATH", "/bin/codex");
        assert_eq!(launch.args, vec!["-y", "@agentclientprotocol/codex-acp"]);
        assert_eq!(
            launch.env,
            vec![("CODEX_PATH".to_string(), "/bin/codex".to_string())]
        );
        let _ = launch.agent();
    }
}
