//! Code-agent profiles: display name, brand colour, terminal glyph and icon.
//!
//! `registries/agents/agents.yaml` is the source of truth. It is compiled into
//! the binary via [`include_str!`] (same pattern as [`crate::providers`]) and
//! parsed once on first use behind a [`OnceLock`]. Icons are committed files
//! under `registries/agents/icons/`; nothing here fetches anything.

use serde::Deserialize;
use std::sync::OnceLock;

/// How one supported code agent is identified in the UI.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentProfile {
    /// Agent id as accepted by `/add`, `sandbox.yml` and the CLI (e.g. `claude`).
    pub id: String,
    /// Human-readable product name (e.g. `Claude Code`).
    pub display_name: String,
    /// Owner of the agent / brand.
    pub vendor: String,
    /// Product homepage.
    pub homepage: String,
    /// Brand colour for the glyph; `None` means "use the theme's text colour".
    pub color: Option<(u8, u8, u8)>,
    /// Single-cell terminal glyph.
    pub glyph: String,
    /// Icon path relative to `registries/agents/`.
    pub icon: String,
}

#[derive(Deserialize)]
struct RegistryFile {
    agents: Vec<RawProfile>,
}

#[derive(Deserialize)]
struct RawProfile {
    id: String,
    display_name: String,
    vendor: String,
    homepage: String,
    color: Option<String>,
    glyph: String,
    icon: String,
}

static PROFILES: OnceLock<Vec<AgentProfile>> = OnceLock::new();

fn parse_hex(hex: &str) -> Option<(u8, u8, u8)> {
    let h = hex.strip_prefix('#')?;
    if h.len() != 6 {
        return None;
    }
    let byte = |i: usize| u8::from_str_radix(&h[i..i + 2], 16).ok();
    Some((byte(0)?, byte(2)?, byte(4)?))
}

/// All agent profiles, in registry order.
pub fn all() -> &'static [AgentProfile] {
    PROFILES.get_or_init(|| {
        let file: RegistryFile =
            serde_yaml::from_str(include_str!("../../../../registries/agents/agents.yaml"))
                .expect("embedded registries/agents/agents.yaml must parse");
        file.agents
            .into_iter()
            .map(|r| AgentProfile {
                color: r.color.as_deref().map(|c| {
                    parse_hex(c).unwrap_or_else(|| {
                        panic!(
                            "registries/agents/agents.yaml: bad color {c:?} for {}",
                            r.id
                        )
                    })
                }),
                id: r.id,
                display_name: r.display_name,
                vendor: r.vendor,
                homepage: r.homepage,
                glyph: r.glyph,
                icon: r.icon,
            })
            .collect()
    })
}

/// The profile for an agent id (exact, case-sensitive), if it is a known agent.
pub fn profile(id: &str) -> Option<&'static AgentProfile> {
    all().iter().find(|p| p.id == id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    const IDS: [&str; 11] = [
        "claude",
        "codex",
        "goose",
        "cursor",
        "opencode",
        "aider",
        "gemini",
        "crush",
        "oh-my-openagent",
        "oh-my-codex",
        "oh-my-claude",
    ];

    #[test]
    fn profiles_cover_all_agents() {
        let ids: Vec<&str> = all().iter().map(|p| p.id.as_str()).collect();
        assert_eq!(ids, IDS);
    }

    #[test]
    fn claude_profile() {
        let p = profile("claude").expect("claude profile");
        assert_eq!(p.display_name, "Claude Code");
        assert_eq!(p.glyph, "✻");
        assert_eq!(p.color, Some((0xD9, 0x77, 0x57)));
        assert_eq!(p.icon, "icons/claude.svg");
    }

    #[test]
    fn codex_has_no_color() {
        assert_eq!(profile("codex").unwrap().color, None);
    }

    #[test]
    fn oh_my_wrappers_share_the_wrapped_agents_icon() {
        let claude = profile("claude").unwrap();
        let omc = profile("oh-my-claude").unwrap();
        assert_eq!(omc.icon, claude.icon);
        assert_eq!(omc.color, claude.color);
        let codex = profile("codex").unwrap();
        let omx = profile("oh-my-codex").unwrap();
        assert_eq!(omx.icon, codex.icon);
        assert_eq!(omx.color, codex.color);
    }

    #[test]
    fn unknown_is_none() {
        assert!(profile("foo/bar").is_none());
        assert!(profile("Claude").is_none());
    }

    #[test]
    fn glyphs_single_cell_and_unique() {
        use unicode_width::UnicodeWidthStr;
        let mut seen = BTreeSet::new();
        for p in all() {
            assert_eq!(p.glyph.chars().count(), 1, "{}: one char", p.id);
            assert_eq!(p.glyph.width(), 1, "{}: one cell", p.id);
            assert!(seen.insert(p.glyph.clone()), "{}: duplicate glyph", p.id);
        }
    }

    #[test]
    fn ids_match_agent_defaults() {
        let defaults: std::collections::BTreeMap<String, serde_yaml::Value> =
            serde_yaml::from_str(include_str!("../../../../config/agent_defaults.yaml")).unwrap();
        let from_defaults: BTreeSet<&str> = defaults.keys().map(String::as_str).collect();
        let from_profiles: BTreeSet<&str> = all().iter().map(|p| p.id.as_str()).collect();
        assert_eq!(from_defaults, from_profiles);
    }
}
