//! The agents this app knows how to start, and how (ADR 0002, decision 1).
//!
//! Three on day one, each through its official ACP adapter: Claude Code
//! through `claude-agent-acp`, Codex through `codex-acp`, Antigravity through
//! its own CLI's `agy acp`. The adapter already on the computer is preferred;
//! for the two npm adapters `npx` is the fallback, and when neither is there
//! the catalogue says what to install. Every other agent comes from the ACP
//! registry ([`crate::registry`]). Nothing here runs anything: it looks and
//! describes, and hands back an [`AgentLaunch`] when asked.

use std::path::PathBuf;

use crate::AgentLaunch;

/// Finds executables, so tests can pretend what the computer has.
pub trait Locate {
    fn which(&self, name: &str) -> Option<PathBuf>;
}

/// One agent as the window lists it.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentInfo {
    pub id: String,
    pub name: String,
    /// Whether this computer can start it now.
    pub available: bool,
    /// How it would start, in words, when available: the adapter found, or `npx`.
    pub via: Option<String>,
    /// What to install when it is not available: a command or an address.
    pub install: Option<String>,
    /// `known` for the three built in, `registry` for the rest.
    pub source: &'static str,
}

const CLAUDE_ADAPTER: &str = "claude-agent-acp";
const CLAUDE_PACKAGE: &str = "@agentclientprotocol/claude-agent-acp";
const CODEX_ADAPTER: &str = "codex-acp";
const CODEX_PACKAGE: &str = "@agentclientprotocol/codex-acp";
const ANTIGRAVITY_CLI: &str = "agy";

pub const CLAUDE_CODE: &str = "claude-code";
pub const CODEX: &str = "codex";
pub const ANTIGRAVITY: &str = "antigravity";

/// The three agents built in, in the order the window shows them.
pub fn known(locator: &dyn Locate) -> Vec<AgentInfo> {
    vec![
        describe(locator, CLAUDE_CODE, "Claude Code"),
        describe(locator, CODEX, "Codex"),
        describe(locator, ANTIGRAVITY, "Antigravity"),
    ]
}

fn describe(locator: &dyn Locate, id: &str, name: &str) -> AgentInfo {
    let launch = launch_for(id, locator);
    let install = match (id, &launch) {
        (_, Ok(_)) => None,
        (CLAUDE_CODE, Err(_)) => Some(format!("npm install -g {CLAUDE_PACKAGE}")),
        (CODEX, Err(_)) => Some(format!("npm install -g {CODEX_PACKAGE}")),
        (ANTIGRAVITY, Err(_)) => Some("https://antigravity.google/docs/cli".to_string()),
        _ => None,
    };
    AgentInfo {
        id: id.to_string(),
        name: name.to_string(),
        available: launch.is_ok(),
        via: launch.as_ref().ok().map(words_for),
        install,
        source: "known",
    }
}

/// The adapter's command in a few words for the window.
fn words_for(launch: &AgentLaunch) -> String {
    let program = launch
        .command
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| launch.command.display().to_string());
    if program.starts_with("npx") {
        launch
            .args
            .iter()
            .find(|a| a.starts_with('@'))
            .map(|p| format!("npx {p}"))
            .unwrap_or(program)
    } else if launch.args.is_empty() {
        program
    } else {
        format!("{program} {}", launch.args.join(" "))
    }
}

/// How to start one of the built-in agents on this computer, or why not.
pub fn launch_for(id: &str, locator: &dyn Locate) -> Result<AgentLaunch, String> {
    match id {
        CLAUDE_CODE => {
            // v1 on purpose: the app speaks v1 until v2 leaves preview.
            let mut launch = adapter_or_npx(locator, CLAUDE_ADAPTER, CLAUDE_PACKAGE)?
                .env("CLAUDE_AGENT_ACP_PROTOCOL", "v1");
            if let Some(claude) = locator.which("claude") {
                launch = launch.env("CLAUDE_CODE_EXECUTABLE", claude.display().to_string());
            }
            Ok(launch)
        }
        CODEX => {
            // Codex's own tools stay read-only on the computer; Whity's tools do
            // the work and the person decides what the agent may do (decision 5).
            let mut launch = adapter_or_npx(locator, CODEX_ADAPTER, CODEX_PACKAGE)?
                .env("INITIAL_AGENT_MODE", "read-only");
            if let Some(codex) = locator.which("codex") {
                launch = launch.env("CODEX_PATH", codex.display().to_string());
            }
            Ok(launch)
        }
        ANTIGRAVITY => locator
            .which(ANTIGRAVITY_CLI)
            .map(|agy| AgentLaunch::new(agy).args(["acp"]))
            .ok_or_else(|| "the Antigravity CLI (agy) isn't on this computer".to_string()),
        _ => Err(format!("no such agent: {id}")),
    }
}

/// The adapter on PATH, else `npx -y <package>` when npx is there.
fn adapter_or_npx(
    locator: &dyn Locate,
    adapter: &str,
    package: &str,
) -> Result<AgentLaunch, String> {
    if let Some(found) = locator.which(adapter) {
        return Ok(AgentLaunch::new(found));
    }
    if let Some(npx) = locator.which("npx") {
        return Ok(AgentLaunch::new(npx).args(["-y", package]));
    }
    Err(format!("neither {adapter} nor npx is on this computer"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    struct Fake(HashMap<&'static str, &'static str>);

    impl Locate for Fake {
        fn which(&self, name: &str) -> Option<PathBuf> {
            self.0.get(name).map(PathBuf::from)
        }
    }

    #[test]
    fn an_adapter_on_the_computer_is_preferred_over_npx() {
        let fake = Fake(HashMap::from([
            ("claude-agent-acp", "/bin/claude-agent-acp"),
            ("npx", "/bin/npx"),
            ("claude", "/bin/claude"),
        ]));
        let launch = launch_for(CLAUDE_CODE, &fake).unwrap();
        assert_eq!(launch.command, PathBuf::from("/bin/claude-agent-acp"));
        assert!(launch.args.is_empty());
        assert!(launch.env.contains(&(
            "CLAUDE_CODE_EXECUTABLE".to_string(),
            "/bin/claude".to_string()
        )));
        assert!(launch
            .env
            .contains(&("CLAUDE_AGENT_ACP_PROTOCOL".to_string(), "v1".to_string())));
    }

    #[test]
    fn npx_is_the_fallback_and_codex_starts_read_only() {
        let fake = Fake(HashMap::from([
            ("npx", "/bin/npx"),
            ("codex", "/bin/codex"),
        ]));
        let launch = launch_for(CODEX, &fake).unwrap();
        assert_eq!(launch.command, PathBuf::from("/bin/npx"));
        assert_eq!(launch.args, vec!["-y", CODEX_PACKAGE]);
        assert!(launch
            .env
            .contains(&("INITIAL_AGENT_MODE".to_string(), "read-only".to_string())));
        assert!(launch
            .env
            .contains(&("CODEX_PATH".to_string(), "/bin/codex".to_string())));
    }

    #[test]
    fn the_catalogue_says_what_is_missing_and_how_to_get_it() {
        let fake = Fake(HashMap::from([("agy", "/bin/agy")]));
        let list = known(&fake);
        assert_eq!(list.len(), 3);
        assert!(!list[0].available);
        assert_eq!(
            list[0].install.as_deref(),
            Some("npm install -g @agentclientprotocol/claude-agent-acp")
        );
        assert!(list[2].available);
        assert_eq!(list[2].via.as_deref(), Some("agy acp"));
        assert_eq!(list[2].install, None);
    }

    #[test]
    fn the_words_for_an_npx_launch_name_the_package() {
        let fake = Fake(HashMap::from([("npx", "/usr/bin/npx")]));
        let list = known(&fake);
        assert_eq!(
            list[0].via.as_deref(),
            Some("npx @agentclientprotocol/claude-agent-acp")
        );
    }
}
