//! What each agent keeps in its own folders of the home: its conversations, and its
//! sign-in. The one place that says it.
//!
//! An agent's folders ([`agent_state_prefixes`]) are on the host, in the sandbox's
//! `state/`, and mounted over the home. Of a home volume only the folders of
//! [`Conversations::InHome`] are put on top of them again, so whatever else the agent
//! writes there, now or in a later version, stays out of the volume: its sign-in, a
//! renewed one, the settings with keys that the host writes for it.
//!
//! So a folder is named here only when no sign-in is in it, and only a whole folder can
//! be: agents replace their files by renaming a new one over them, and
//! a database has files beside it.

use crate::config::AgentType;

/// Where an agent keeps what it must remember, and what must not leave the device. All
/// paths are from the home.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AgentFiles {
    pub conversations: Conversations,
    /// Files and folders with its sign-in, tokens and keys, wherever it writes one.
    pub sign_ins: &'static [&'static str],
}

/// Where the conversations of an agent are when its sandbox has a home volume.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Conversations {
    /// In the home volume: these folders. The first one has the conversations, the
    /// others what belongs to them (plans, the files as they were before a change).
    InHome(&'static [&'static str]),
    /// Where they are without one, and why.
    Outside(&'static str),
}

const CLAUDE: AgentFiles = AgentFiles {
    conversations: Conversations::InHome(&[
        ".claude/projects",
        ".claude/file-history",
        ".claude/plans",
        ".claude/tasks",
    ]),
    sign_ins: &[".claude/.credentials.json", ".claude/.claude.json"],
};

const CODEX: AgentFiles = AgentFiles {
    conversations: Conversations::InHome(&[".codex/sessions", ".codex/archived_sessions"]),
    // The second one: of its MCP servers.
    sign_ins: &[".codex/auth.json", ".codex/.credentials.json"],
};

/// The entry of `agent`.
pub fn agent_files(agent: AgentType) -> AgentFiles {
    match agent {
        AgentType::Claude | AgentType::OhMyClaude => CLAUDE,
        AgentType::Codex | AgentType::OhMyCodex => CODEX,
        AgentType::Gemini => AgentFiles {
            // `tmp` is Gemini's name for its projects: chats, plans, checkpoints. (And
            // the search program it downloads.)
            conversations: Conversations::InHome(&[".gemini/tmp", ".gemini/history"]),
            sign_ins: &[
                ".gemini/oauth_creds.json",
                ".gemini/gemini-credentials.json",
                ".gemini/mcp-oauth-tokens.json",
                ".gemini/a2a-oauth-tokens.json",
            ],
        },
        AgentType::Goose => AgentFiles {
            conversations: Conversations::InHome(&[".local/share/goose/sessions"]),
            // `secrets.yaml`, and a folder for each provider with a sign-in of its own.
            sign_ins: &[".config/goose"],
        },
        AgentType::Cursor => AgentFiles {
            conversations: Conversations::InHome(&[".cursor/chats"]),
            sign_ins: &[".config/cursor/auth.json"],
        },
        AgentType::OhMyOpenAgent => AgentFiles {
            conversations: Conversations::InHome(&[".omo/agent/sessions"]),
            sign_ins: &[".omo/agent/auth.json"],
        },
        AgentType::Opencode => AgentFiles {
            conversations: Conversations::Outside(
                "OpenCode keeps its sign-ins in the same database (the table `credential`)",
            ),
            sign_ins: &[
                ".local/share/opencode/auth.json",
                ".local/share/opencode/opencode.db",
            ],
        },
        AgentType::Crush => AgentFiles {
            conversations: Conversations::Outside(
                "Crush keeps them in the project's folder (`.crush`), beside settings that can \
                 hold a key",
            ),
            sign_ins: &[".local/share/crush/crush.json", ".config/crush/crush.json"],
        },
        AgentType::Aider => AgentFiles {
            conversations: Conversations::Outside(
                "Aider has no conversations to go back to, only a log in the project's folder",
            ),
            sign_ins: &[".aider/oauth-keys.env"],
        },
    }
}

/// The folders of a home volume that a sandbox of `agent` has on top of the agent's own
/// ones. None for an agent that keeps its conversations elsewhere.
pub fn home_conversations(agent: AgentType) -> &'static [&'static str] {
    match agent_files(agent).conversations {
        Conversations::InHome(folders) => folders,
        Conversations::Outside(_) => &[],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::deploy::agent_state_prefixes;
    use std::path::Path;

    fn repo(path: &str) -> std::path::PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../..")
            .join(path)
    }

    /// `registries/docker` has an image for each agent. One without an entry here would
    /// have its conversations nowhere, or its sign-in in a volume.
    #[test]
    fn every_agent_of_the_registry_has_an_entry() {
        let mut agents: Vec<String> = std::fs::read_dir(repo("registries/docker"))
            .unwrap()
            .filter_map(|e| e.unwrap().file_name().into_string().ok())
            .filter_map(|name| name.strip_prefix("Dockerfile.").map(str::to_string))
            .filter(|name| !matches!(name.as_str(), "base" | "docker-base"))
            .collect();
        agents.sort();
        let mut known: Vec<String> = AgentType::ALL.iter().map(|a| a.to_string()).collect();
        known.sort();
        assert_eq!(agents, known, "an entry for each agent in `agent_files`");
        for agent in AgentType::ALL {
            let files = agent_files(*agent);
            assert!(!files.sign_ins.is_empty(), "{agent}: where is its sign-in?");
            assert_ne!(files.conversations, Conversations::InHome(&[]), "{agent}");
        }
    }

    /// Conversations are folders inside the agent's own, and no sign-in is in, above or
    /// beside them where the volume would have it.
    #[test]
    fn no_sign_in_is_where_conversations_are() {
        for agent in AgentType::ALL {
            let own = agent_state_prefixes(*agent);
            let below = |path: &str| {
                own.iter()
                    .any(|dir| path != *dir && Path::new(path).starts_with(dir))
            };
            let AgentFiles { sign_ins, .. } = agent_files(*agent);
            for folder in home_conversations(*agent) {
                assert!(
                    below(folder),
                    "{agent}: {folder} is not in a mounted folder"
                );
                for sign_in in sign_ins {
                    let (a, b) = (Path::new(folder), Path::new(sign_in));
                    assert!(!a.starts_with(b) && !b.starts_with(a), "{agent}: {sign_in}");
                }
            }
            for sign_in in sign_ins {
                assert!(
                    below(sign_in) || own.contains(sign_in),
                    "{agent}: {sign_in} would be written into the volume"
                );
            }
        }
    }

    /// An agent that is started by hand in another one's sandbox writes its sign-in into
    /// the home. The user is warned of it before the volume leaves the device.
    #[test]
    fn a_sign_in_in_a_volume_is_among_the_secrets_that_are_listed() {
        let rules = repo("guest/crates/exec-agent/src/secret_files.rs");
        let rules = std::fs::read_to_string(rules).unwrap();
        for agent in AgentType::ALL {
            for sign_in in agent_files(*agent).sign_ins {
                // Of a folder the file with the keys.
                let file = match *sign_in {
                    ".config/goose" => ".config/goose/secrets.yaml",
                    file => file,
                };
                assert!(rules.contains(&format!("\"{file}\"")), "{agent}: {file}");
            }
        }
    }
}
