//! What a volume that is a user's home does not have: sign-ins. A volume holds what
//! belongs to the project (files, tools, settings, conversations), and it can be copied,
//! kept in versions, shared and sent.
//!
//! The guest mounts folders of the sandbox itself over the ones of [`kept_out`], so what
//! is written there lives as long as the sandbox. Only a folder can be kept out:
//! programs replace a file by renaming a new one over it, which ends a mount on it. So
//! some sign-ins stay possible in a volume, and `nanosb volume secrets` warns of them.
//! `secret_files.rs` of the guest has all its rules; the test here has the reason for each
//! one that is not kept out.

use super::agent_files::home_conversations;
use super::agent_state_prefixes;
use crate::config::AgentType;

/// The folders of tools in which their sign-in is, and nothing else that a project needs.
/// Each is the tool's own: `.config` as a whole has settings, `.cargo` and `.gem` have
/// installed programs.
const TOOLS: &[&str] = &[
    // Keys, and the hosts and settings that belong to them.
    ".ssh",
    ".gnupg",
    // Clouds.
    ".aws",
    ".azure",
    ".config/gcloud",
    // Containers and clusters.
    ".docker",
    ".kube",
    ".terraform.d",
    // Code hosts.
    ".config/gh",
    ".config/glab-cli",
];

/// A folder of agents without a sign-in: skills, which a project can bring for all of them.
const SHARED: &str = ".agents";

/// The folders kept out of a home volume, from the home: those of [`TOOLS`], and those of
/// every agent, also of one that somebody starts by hand in the sandbox of another. (The
/// sandbox's own agent has folders of the host there, which are mounted over these.)
pub fn kept_out() -> Vec<String> {
    let agents = AgentType::ALL.iter().flat_map(|a| agent_state_prefixes(*a));
    let agents = agents.filter(|dir| *dir != SHARED);
    sorted(agents.chain(TOOLS.iter().copied()))
}

/// The folders with the conversations of every agent, which are in the home volume though
/// they lie in folders of [`kept_out`].
pub fn all_conversations() -> Vec<String> {
    let all = AgentType::ALL.iter().flat_map(|a| home_conversations(*a));
    sorted(all.copied())
}

/// Each once.
fn sorted<'a>(folders: impl Iterator<Item = &'a str>) -> Vec<String> {
    let once: std::collections::BTreeSet<&str> = folders.collect();
    once.into_iter().map(str::to_string).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::deploy::agent_files;
    use std::path::Path;

    /// Rules of `secret_files.rs` for a place that is not kept out, and why.
    const ONLY_A_WARNING: &[(&str, &str)] = &[
        (
            ".claude.json",
            "a file in the home; `CLAUDE_CONFIG_DIR` moves it into `.claude`",
        ),
        (
            ".config/git/credentials",
            "`.config/git` has the settings of Git",
        ),
        (".cargo/credentials.toml", "`.cargo` has installed programs"),
        (".gem/credentials", "`.gem` has installed programs"),
        (
            ".m2/settings.xml",
            "`.m2` has the settings and packages of a project",
        ),
    ];

    /// The strings of the list `name` in the guest's rules.
    fn rules(name: &str) -> Vec<String> {
        let file = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../guest/crates/exec-agent/src/secret_files.rs");
        let text = std::fs::read_to_string(file).unwrap();
        let from = text
            .split_once(&format!("const {name}: &[&str] = &["))
            .unwrap()
            .1;
        let list = from.split_once("];").unwrap().0;
        let code = list.lines().map(|l| l.split("//").next().unwrap());
        let code: String = code.collect();
        code.split('"')
            .skip(1)
            .step_by(2)
            .map(str::to_string)
            .collect()
    }

    #[test]
    fn every_rule_for_a_folder_is_kept_out_or_explained() {
        let out = kept_out();
        let kept = |place: &str| out.iter().any(|dir| Path::new(place).starts_with(dir));
        let places = [rules("PATHS"), rules("FOLDERS")].concat();
        assert!(
            places.len() > 25 && places.contains(&".ssh".into()),
            "{places:?}"
        );
        for place in &places {
            let why = ONLY_A_WARNING.iter().any(|(p, _)| p == place);
            assert!(
                kept(place) != why,
                "{place}: kept out, or the reason why not"
            );
        }
        for (place, _) in ONLY_A_WARNING {
            assert!(places.contains(&place.to_string()), "{place} is no rule");
        }
        // What is kept out for its sign-in is also listed, where it was written before.
        for tool in TOOLS {
            let listed = |p: &String| Path::new(p).starts_with(tool);
            assert!(places.iter().any(listed), "{tool}");
        }
    }

    #[test]
    fn agents_sign_in_outside_and_talk_inside() {
        let (out, talks) = (kept_out(), all_conversations());
        for agent in AgentType::ALL {
            for sign_in in agent_files(*agent).sign_ins {
                let path = Path::new(sign_in);
                assert!(
                    out.iter().any(|d| path.starts_with(d)),
                    "{agent}: {sign_in}"
                );
                assert!(
                    !talks.iter().any(|d| path.starts_with(d)),
                    "{agent}: {sign_in}"
                );
            }
            for folder in home_conversations(*agent) {
                assert!(talks.contains(&folder.to_string()), "{agent}: {folder}");
            }
        }
    }

    /// Settings and tools of the project stay, and no folder lies in another one.
    #[test]
    fn only_folders_of_one_program_are_kept_out() {
        let out = kept_out();
        for stays in [
            "",
            ".config",
            ".local",
            ".local/share",
            ".local/bin",
            ".cache",
            ".cargo",
            ".npm",
            ".agents",
        ] {
            assert!(!out.contains(&stays.to_string()), "{stays}");
        }
        for (n, a) in out.iter().enumerate() {
            let inside = out.iter().skip(n + 1).any(|b| Path::new(b).starts_with(a));
            assert!(!inside, "{a} has another one in it");
        }
    }
}
