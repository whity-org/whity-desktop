//! The ACP registry: every agent that speaks the protocol and how to get it,
//! published as one JSON file at
//! `https://cdn.agentclientprotocol.com/registry/v1/latest/registry.json`.
//! The app fetches and caches it; this module reads the cache and says which
//! entries this computer can start. An `npx` distribution starts when `npx`
//! is there; a `uvx` one when `uvx` is; a binary distribution is an archive
//! to download and verify, which this app does not do yet, so it is listed
//! with its address for the person to install.

use std::collections::BTreeMap;
use std::path::Path;

use serde::Deserialize;

use crate::catalog::{AgentInfo, Locate};
use crate::AgentLaunch;

/// Where the live registry is published.
pub const URL: &str = "https://cdn.agentclientprotocol.com/registry/v1/latest/registry.json";

#[derive(Debug, Deserialize)]
struct Registry {
    #[serde(default)]
    agents: Vec<Entry>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Entry {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub distribution: Distribution,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct Distribution {
    pub npx: Option<PackageRun>,
    pub uvx: Option<PackageRun>,
    #[serde(default)]
    pub binary: BTreeMap<String, Binary>,
}

/// `npx`'s or `uvx`'s way: a package, extra arguments, environment.
#[derive(Debug, Clone, Deserialize)]
pub struct PackageRun {
    pub package: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Binary {
    pub archive: String,
    #[serde(default)]
    pub cmd: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub sha256: String,
}

/// The registry's agents, from its JSON.
pub fn parse(json: &str) -> Result<Vec<Entry>, String> {
    serde_json::from_str::<Registry>(json)
        .map(|r| r.agents)
        .map_err(|e| format!("the registry isn't readable: {e}"))
}

pub fn load(path: &Path) -> Result<Vec<Entry>, String> {
    let json = std::fs::read_to_string(path)
        .map_err(|e| format!("couldn't read the registry cache: {e}"))?;
    parse(&json)
}

/// This computer's platform key as the registry spells it.
pub fn platform_key() -> String {
    let os = match std::env::consts::OS {
        "macos" => "darwin",
        other => other,
    };
    format!("{os}-{}", std::env::consts::ARCH)
}

impl Entry {
    /// How to start this entry here, when a package runner is available.
    pub fn launch(&self, locator: &dyn Locate) -> Option<AgentLaunch> {
        if let (Some(run), Some(npx)) = (&self.distribution.npx, locator.which("npx")) {
            return Some(
                AgentLaunch::new(npx)
                    .args(["-y".to_string(), run.package.clone()])
                    .args(run.args.clone())
                    .envs(run.env.clone()),
            );
        }
        if let (Some(run), Some(uvx)) = (&self.distribution.uvx, locator.which("uvx")) {
            return Some(
                AgentLaunch::new(uvx)
                    .args(run.args.clone())
                    .args([run.package.clone()])
                    .envs(run.env.clone()),
            );
        }
        None
    }

    /// The entry as the window lists it, for this computer.
    pub fn info(&self, locator: &dyn Locate, platform: &str) -> AgentInfo {
        let launch = self.launch(locator);
        let install = if launch.is_some() {
            None
        } else if let Some(run) = &self.distribution.npx {
            Some(format!("npm install -g {}", run.package))
        } else if let Some(run) = &self.distribution.uvx {
            Some(format!("uv tool install {}", run.package))
        } else {
            self.distribution
                .binary
                .get(platform)
                .map(|b| b.archive.clone())
        };
        AgentInfo {
            id: format!("registry:{}", self.id),
            name: self.name.clone(),
            available: launch.is_some(),
            via: launch.as_ref().map(|l| {
                let program = l
                    .command
                    .file_name()
                    .map(|n| n.to_string_lossy().to_string())
                    .unwrap_or_default();
                format!("{program} {}", l.args.join(" "))
            }),
            install,
            source: "registry",
        }
    }
}

impl AgentLaunch {
    pub(crate) fn envs<I, K, V>(mut self, env: I) -> Self
    where
        I: IntoIterator<Item = (K, V)>,
        K: Into<String>,
        V: Into<String>,
    {
        self.env
            .extend(env.into_iter().map(|(k, v)| (k.into(), v.into())));
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::path::PathBuf;

    struct Fake(HashMap<&'static str, &'static str>);

    impl Locate for Fake {
        fn which(&self, name: &str) -> Option<PathBuf> {
            self.0.get(name).map(PathBuf::from)
        }
    }

    fn registry() -> Vec<Entry> {
        parse(include_str!("../tests/fixtures/registry.json")).unwrap()
    }

    #[test]
    fn the_published_registry_reads_and_names_the_three_agents() {
        let entries = registry();
        assert!(entries.len() >= 40, "{}", entries.len());
        for id in ["claude-acp", "codex-acp", "antigravity-acp"] {
            assert!(entries.iter().any(|e| e.id == id), "{id} missing");
        }
    }

    #[test]
    fn an_npx_entry_starts_through_npx_and_a_binary_one_is_an_address() {
        let entries = registry();
        let codex = entries.iter().find(|e| e.id == "codex-acp").unwrap();
        let with_npx = Fake(HashMap::from([("npx", "/bin/npx")]));
        let launch = codex.launch(&with_npx).unwrap();
        assert_eq!(launch.args[0], "-y");
        assert!(launch.args[1].starts_with("@agentclientprotocol/codex-acp"));
        let info = codex.info(&with_npx, "linux-x86_64");
        assert!(info.available);
        assert_eq!(info.id, "registry:codex-acp");

        let antigravity = entries.iter().find(|e| e.id == "antigravity-acp").unwrap();
        let info = antigravity.info(&with_npx, "linux-x86_64");
        assert!(
            !info.available,
            "a binary-only entry is not started by this app yet"
        );
        assert!(
            info.install
                .as_deref()
                .unwrap_or_default()
                .contains("linux-x86_64"),
            "{info:?}"
        );
    }

    #[test]
    fn without_npx_an_npx_entry_says_how_to_install() {
        let entries = registry();
        let codex = entries.iter().find(|e| e.id == "codex-acp").unwrap();
        let info = codex.info(&Fake(HashMap::new()), "windows-x86_64");
        assert!(!info.available);
        assert!(info
            .install
            .as_deref()
            .unwrap_or_default()
            .starts_with("npm install -g @agentclientprotocol/codex-acp"));
    }
}
