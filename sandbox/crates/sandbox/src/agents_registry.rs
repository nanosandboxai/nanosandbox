//! Agents Registry Client
//!
//! Resolves agent definitions, skills, and MCP references from a local
//! registries directory (cloned or shipped as a path).

use crate::config::file::expand_env_vars_with;
use crate::config::{AgentDefinition, AgentMcpRef, McpServerConfig, ResolvedAgentConfig, SkillDef};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Duration;
use tracing::{debug, warn};

const DEFAULT_PUBLIC_SKILLS_CATALOG_URL: &str = "https://openskills.space/api/skills";
const DEFAULT_REMOTE_LOCAL_SKILLS_CATALOG_URL: &str =
    "https://raw.githubusercontent.com/nanosandboxai/nanosandbox-ai/main/src/data/skills-local.json";
const DEFAULT_LOCAL_SKILLS_RAW_BASE_URL: &str =
    "https://raw.githubusercontent.com/nanosandboxai/nanosandbox/main/registries";
const DEFAULT_HTTP_TIMEOUT_SECS: u64 = 10;

/// The built-in nanosandbox catalog's source id (the local registry index
/// and the hosted `skills-local.json`).
pub const BUILTIN_CATALOG_NANOSANDBOX: &str = "nanosandbox";
/// The built-in public catalog's source id (`openskills.space`).
pub const BUILTIN_CATALOG_PUBLIC: &str = "public";
/// The largest catalog list a custom source may serve (5 MiB).
pub const CUSTOM_CATALOG_MAX_BYTES: u64 = 5 * 1024 * 1024;

/// Registry index (parsed from index.json).
#[derive(Debug, Clone, Deserialize)]
pub struct RegistryIndex {
    #[serde(default)]
    pub agents: Vec<RegistryAgentEntry>,
    #[serde(default)]
    pub skills: Vec<RegistrySkillEntry>,
}

/// Agent entry in the registry index.
#[derive(Debug, Clone, Deserialize)]
pub struct RegistryAgentEntry {
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub skills: Vec<String>,
    #[serde(default)]
    pub mcps: Vec<String>,
    pub path: String,
}

/// Skill entry in the registry index.
#[derive(Debug, Clone, Deserialize)]
pub struct RegistrySkillEntry {
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub tags: Vec<String>,
    pub path: String,
}

/// One skill catalog: a URL serving a JSON list of skills, in either shape
/// the built-ins use. The Nanosandbox shape `[{name, description, tags,
/// path}]` reads each `path` relative to `base_url` (default: the URL's
/// folder); the public shape `[{name, description, tags, sourceUrl}]` (also
/// wrapped as `{"skills": [...]}`) points at each skill's source.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CatalogSourceConfig {
    /// [`BUILTIN_CATALOG_NANOSANDBOX`], [`BUILTIN_CATALOG_PUBLIC`] or a
    /// caller's id.
    pub id: String,
    pub name: String,
    /// The list's URL (empty: no list; the nanosandbox built-in still has
    /// the local registry index).
    pub url: String,
    /// Where `path` entries are read from (default: the URL's folder).
    pub base_url: Option<String>,
}

/// One entry of the skill catalog.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CatalogSkill {
    pub name: String,
    pub description: String,
    pub tags: Vec<String>,
    /// The id of the [`CatalogSourceConfig`] it was listed by.
    pub source: String,
    /// Public-shape skills: the upstream source URL.
    pub url: Option<String>,
    /// Nanosandbox-shape skills: the path under the source's base.
    pub local_path: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SkillSource {
    Local,
    Public,
}

#[derive(Debug, Clone)]
struct SkillCatalogEntry {
    name: String,
    /// How it is fetched: a `path` (Local) or a `sourceUrl` (Public).
    source: SkillSource,
    /// The catalog source's id.
    source_id: String,
    description: String,
    tags: Vec<String>,
    local_path: Option<String>,
    source_url: Option<String>,
}

/// One list entry in either catalog shape.
#[derive(Debug, Clone, Deserialize)]
struct CatalogListEntry {
    #[serde(default)]
    name: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    tags: Vec<String>,
    #[serde(default)]
    path: Option<String>,
    #[serde(default, rename = "sourceUrl")]
    source_url: Option<String>,
}

/// Raw agent YAML file structure.
#[derive(Debug, Deserialize)]
struct AgentYaml {
    metadata: AgentYamlMetadata,
    spec: AgentYamlSpec,
}

#[derive(Debug, Deserialize)]
struct AgentYamlMetadata {
    name: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    tags: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct AgentYamlSpec {
    #[serde(default)]
    prompt: String,
    #[serde(default)]
    skills: Vec<String>,
    #[serde(default)]
    mcps: Vec<AgentYamlMcp>,
}

#[derive(Debug, Deserialize)]
struct AgentYamlMcp {
    name: String,
    #[serde(default)]
    source: String,
    #[serde(default)]
    package: Option<String>,
    #[serde(default)]
    env: HashMap<String, String>,
}

/// Client for reading agent definitions and skills from a local registry directory.
#[derive(Debug, Clone)]
pub struct AgentsRegistryClient {
    base_path: Option<PathBuf>,
    index: RegistryIndex,
    /// The catalogs, in listing order (default: the two built-ins).
    sources: Vec<CatalogSourceConfig>,
    http_timeout_secs: u64,
}

/// The built-in catalogs with these URLs.
fn builtin_sources(public: &str, local: &str, local_raw_base: &str) -> Vec<CatalogSourceConfig> {
    vec![
        CatalogSourceConfig {
            id: BUILTIN_CATALOG_NANOSANDBOX.to_string(),
            name: "Nanosandbox".to_string(),
            url: local.to_string(),
            base_url: Some(local_raw_base.to_string()),
        },
        CatalogSourceConfig {
            id: BUILTIN_CATALOG_PUBLIC.to_string(),
            name: "Public".to_string(),
            url: public.to_string(),
            base_url: None,
        },
    ]
}

/// The built-ins as the `NANOSB_SKILLS_*` variables (or the defaults) set
/// them.
fn builtin_sources_from_env() -> Vec<CatalogSourceConfig> {
    builtin_sources(
        &std::env::var("NANOSB_SKILLS_PUBLIC_CATALOG_URL")
            .unwrap_or_else(|_| DEFAULT_PUBLIC_SKILLS_CATALOG_URL.to_string()),
        &std::env::var("NANOSB_SKILLS_LOCAL_CATALOG_URL")
            .unwrap_or_else(|_| DEFAULT_REMOTE_LOCAL_SKILLS_CATALOG_URL.to_string()),
        &std::env::var("NANOSB_LOCAL_SKILLS_RAW_BASE_URL")
            .unwrap_or_else(|_| DEFAULT_LOCAL_SKILLS_RAW_BASE_URL.to_string()),
    )
}

fn http_timeout_from_env() -> u64 {
    std::env::var("NANOSB_SKILLS_HTTP_TIMEOUT_SECS")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .filter(|v| *v > 0)
        .unwrap_or(DEFAULT_HTTP_TIMEOUT_SECS)
}

/// The folder of `url` (no query or fragment, up to its last `/` after the
/// host).
fn url_folder(url: &str) -> String {
    let url = url.split(['?', '#']).next().unwrap_or(url);
    let path_start = url
        .find("://")
        .map(|i| i + 3)
        .and_then(|h| url[h..].find('/').map(|p| h + p));
    match path_start {
        Some(start) => {
            let last = url.rfind('/').unwrap_or(start);
            url[..last.max(start)].to_string()
        }
        None => url.to_string(),
    }
}

impl AgentsRegistryClient {
    /// Create a client from a local filesystem path (cloned registry).
    pub fn from_path(path: &Path) -> Result<Self, String> {
        let index_path = path.join("index.json");
        if !index_path.exists() {
            return Err(format!(
                "Registry index not found at {}",
                index_path.display()
            ));
        }

        let content = std::fs::read_to_string(&index_path)
            .map_err(|e| format!("Failed to read registry index: {}", e))?;
        let index: RegistryIndex = serde_json::from_str(&content)
            .map_err(|e| format!("Failed to parse registry index: {}", e))?;

        debug!(
            "Loaded agents registry: {} agents, {} skills",
            index.agents.len(),
            index.skills.len()
        );

        Ok(Self {
            base_path: Some(path.to_path_buf()),
            index,
            sources: builtin_sources_from_env(),
            http_timeout_secs: http_timeout_from_env(),
        })
    }

    /// The registry the TUI and the desktop app use, first found of:
    /// `$NANOSB_REGISTRY_PATH`, `~/.nanosandbox/registries/`, `../registries`
    /// (the development layout, relative to the working directory); else
    /// [`online_only`](Self::online_only). A directory counts when it has an
    /// `index.json`.
    pub fn load_default() -> Self {
        // 1. Env var override
        if let Ok(path) = std::env::var("NANOSB_REGISTRY_PATH") {
            let p = Path::new(&path);
            if p.join("index.json").exists() {
                match Self::from_path(p) {
                    Ok(client) => return client,
                    Err(e) => eprintln!("Warning: failed to load registry from {}: {}", path, e),
                }
            }
        }

        // 2. ~/.nanosandbox/registries/
        {
            let p = nanosb_platform::sys::nanosb_home().join("registries");
            if p.join("index.json").exists() {
                if let Ok(client) = Self::from_path(&p) {
                    return client;
                }
            }
        }

        // 3. Sibling directory (development layout)
        if let Ok(cwd) = std::env::current_dir() {
            let p = cwd.join("../registries");
            if p.join("index.json").exists() {
                if let Ok(client) = Self::from_path(&p) {
                    return client;
                }
            }
        }

        Self::online_only()
    }

    /// Create a client with no local registry and online metadata enabled.
    pub fn online_only() -> Self {
        Self {
            base_path: None,
            index: RegistryIndex {
                agents: Vec::new(),
                skills: Vec::new(),
            },
            sources: builtin_sources_from_env(),
            http_timeout_secs: http_timeout_from_env(),
        }
    }

    /// List all available agent names.
    pub fn list_agents(&self) -> Vec<&RegistryAgentEntry> {
        self.index.agents.iter().collect()
    }

    /// List all available skill names.
    pub fn list_skills(&self) -> Vec<&RegistrySkillEntry> {
        self.index.skills.iter().collect()
    }

    /// Whether this client was loaded from a local registry directory
    /// (as opposed to the online-only fallback with an empty local index).
    pub fn has_local_registry(&self) -> bool {
        self.base_path.is_some()
    }

    /// Resolve an agent definition by name.
    pub fn resolve_agent(&self, name: &str) -> Result<AgentDefinition, String> {
        let entry = self
            .index
            .agents
            .iter()
            .find(|a| a.name == name)
            .ok_or_else(|| format!("Agent '{}' not found in registry", name))?;

        let base_path = self
            .base_path
            .as_ref()
            .ok_or_else(|| "No local agents registry available for agent resolution".to_string())?;
        let yaml_path = base_path.join(&entry.path);
        let content = std::fs::read_to_string(&yaml_path)
            .map_err(|e| format!("Failed to read agent file {}: {}", yaml_path.display(), e))?;

        let agent_yaml: AgentYaml = serde_yaml::from_str(&content)
            .map_err(|e| format!("Failed to parse agent YAML {}: {}", entry.path, e))?;

        Ok(AgentDefinition {
            name: agent_yaml.metadata.name,
            description: agent_yaml.metadata.description,
            prompt: agent_yaml.spec.prompt.trim().to_string(),
            skills: agent_yaml.spec.skills,
            mcps: agent_yaml
                .spec
                .mcps
                .into_iter()
                .map(|m| AgentMcpRef {
                    name: m.name,
                    source: m.source,
                    package: m.package,
                    env: m.env,
                })
                .collect(),
            tags: agent_yaml.metadata.tags,
        })
    }

    /// Use the two built-in catalogs with these URLs (the defaults come
    /// from the `NANOSB_SKILLS_*` environment variables); an empty URL is no
    /// catalog.
    pub fn with_catalog_urls(
        mut self,
        public_catalog: &str,
        local_catalog: &str,
        local_raw_base: &str,
    ) -> Self {
        self.sources = builtin_sources(public_catalog, local_catalog, local_raw_base);
        self
    }

    /// Use `sources` as the catalogs, in this order (the local registry
    /// index is listed under [`BUILTIN_CATALOG_NANOSANDBOX`] when that id is
    /// among them).
    pub fn with_sources(mut self, sources: Vec<CatalogSourceConfig>) -> Self {
        self.sources = sources;
        self
    }

    /// The catalogs this client lists, in order.
    pub fn sources(&self) -> &[CatalogSourceConfig] {
        &self.sources
    }

    /// `id` names a built-in catalog.
    pub fn is_builtin_catalog(id: &str) -> bool {
        id == BUILTIN_CATALOG_NANOSANDBOX || id == BUILTIN_CATALOG_PUBLIC
    }

    /// Every catalog entry, source by source in [`sources`](Self::sources)
    /// order (the nanosandbox source starts with the local index). Within
    /// one source a name is listed once (the entry `resolve_skill` would
    /// pick); the same name in two sources is two entries. A catalog that
    /// cannot be fetched is skipped (the tests' way in).
    #[cfg(test)]
    pub fn list_catalog(&self) -> Vec<CatalogSkill> {
        self.list_catalog_with_errors().0
    }

    /// Every catalog entry, source by source in [`sources`](Self::sources)
    /// order (the nanosandbox source starts with the local index; within
    /// one source a name is listed once, the entry `resolve_skill` would
    /// pick), and, for each catalog that could not be fetched or parsed,
    /// its source id and why (empty when every configured catalog was read;
    /// an empty URL is no catalog).
    pub fn list_catalog_with_errors(&self) -> (Vec<CatalogSkill>, Vec<(String, String)>) {
        let (remote, errors) = self.load_remote_skill_catalog_checked();
        let mut list = Vec::new();
        for source in &self.sources {
            let mine: Vec<SkillCatalogEntry> = remote
                .iter()
                .filter(|e| e.source_id == source.id)
                .cloned()
                .collect();
            let local = source.id == BUILTIN_CATALOG_NANOSANDBOX;
            let index_names = self
                .index
                .skills
                .iter()
                .filter(|_| local)
                .map(|s| s.name.clone());
            let mut seen = std::collections::HashSet::new();
            let names: Vec<String> = index_names
                .chain(mine.iter().map(|e| e.name.clone()))
                .filter(|n| !n.trim().is_empty())
                .filter(|n| seen.insert(n.clone()))
                .collect();
            list.extend(names.into_iter().filter_map(|n| {
                local
                    .then(|| self.local_catalog_entry_for(&n))
                    .flatten()
                    .or_else(|| select_skill_entry(&n, &mine))
                    .map(|e| CatalogSkill {
                        name: e.name,
                        description: e.description,
                        tags: e.tags,
                        source: e.source_id,
                        url: e.source_url,
                        local_path: e.local_path,
                    })
            }));
        }
        (list, errors)
    }

    /// Download one catalog skill's markdown and parse it (its source must
    /// be one of this client's [`sources`](Self::sources)).
    pub fn fetch_catalog_skill(&self, skill: &CatalogSkill) -> Result<SkillDef, String> {
        if !self.sources.iter().any(|s| s.id == skill.source) {
            return Err(format!("The catalog of '{}' is not configured", skill.name));
        }
        let entry = SkillCatalogEntry {
            name: skill.name.clone(),
            source: if skill.url.is_some() {
                SkillSource::Public
            } else {
                SkillSource::Local
            },
            source_id: skill.source.clone(),
            description: skill.description.clone(),
            tags: skill.tags.clone(),
            local_path: skill.local_path.clone(),
            source_url: skill.url.clone(),
        };
        match entry.source {
            SkillSource::Local => self.resolve_local_skill_from_catalog_entry(&entry),
            SkillSource::Public => self.resolve_public_skill_from_catalog_entry(&entry),
        }
    }

    /// Resolve a skill by name using skill catalog metadata.
    ///
    /// Resolution is deterministic:
    /// - Match by name in merged metadata.
    /// - Prefer local source over public when duplicates exist.
    /// - If name is absent from metadata, return unknown skill.
    pub fn resolve_skill(&self, name: &str) -> Result<SkillDef, String> {
        if let Some(local_entry) = self.local_catalog_entry_for(name) {
            return self.resolve_local_skill_from_catalog_entry(&local_entry);
        }

        let remote_catalog = self.load_remote_skill_catalog();
        let entry = select_skill_entry(name, &remote_catalog).ok_or_else(|| {
            format!(
                "Unknown skill '{}': not found in skill metadata catalog",
                name
            )
        })?;

        match entry.source {
            SkillSource::Local => self.resolve_local_skill_from_catalog_entry(&entry),
            SkillSource::Public => self.resolve_public_skill_from_catalog_entry(&entry),
        }
    }

    /// Resolve a full agent config: agent definition + all skills + MCPs.
    ///
    /// `extra_skills` are additional skill names to include beyond what the
    /// agent definition specifies.
    pub fn resolve_full(
        &self,
        agent_name: &str,
        extra_skills: &[String],
    ) -> Result<ResolvedAgentConfig, String> {
        self.resolve_full_with_env(agent_name, extra_skills, &|name| std::env::var(name).ok())
    }

    /// [`Self::resolve_full`] expanding `${VAR}` in MCP env through `lookup`
    /// instead of the process environment.
    pub fn resolve_full_with_env(
        &self,
        agent_name: &str,
        extra_skills: &[String],
        lookup: &dyn Fn(&str) -> Option<String>,
    ) -> Result<ResolvedAgentConfig, String> {
        let agent = self.resolve_agent(agent_name)?;

        // Collect unique skill names (agent's skills + extras)
        let mut skill_names: Vec<String> = agent.skills.clone();
        for s in extra_skills {
            if !skill_names.contains(s) {
                skill_names.push(s.clone());
            }
        }

        // Resolve all skills
        let mut skills = Vec::new();
        for name in &skill_names {
            skills.push(self.resolve_skill(name)?);
        }

        // Resolve MCPs into McpServerConfig
        let mut mcp_servers = HashMap::new();
        for mcp_ref in &agent.mcps {
            match resolve_mcp_ref(mcp_ref, lookup) {
                Ok(config) => {
                    mcp_servers.insert(mcp_ref.name.clone(), config);
                }
                Err(e) => warn!("Failed to resolve MCP '{}': {}", mcp_ref.name, e),
            }
        }

        Ok(ResolvedAgentConfig {
            agent_name: agent.name,
            prompt: agent.prompt,
            skills,
            mcp_servers,
            auto_mode: false,
            interactive: false,
            permissions: crate::config::Permissions::Default,
            agent_type: None,
            claude_settings: None,
        })
    }

    /// Resolve a list of skills with no agent definition.
    ///
    /// Returns a `ResolvedAgentConfig` with only the given skills populated
    /// and all other fields at their defaults.
    pub fn resolve_skills_only(&self, skills: &[String]) -> Result<ResolvedAgentConfig, String> {
        let mut resolved_skills = Vec::new();
        for name in skills {
            resolved_skills.push(self.resolve_skill(name)?);
        }
        Ok(ResolvedAgentConfig {
            agent_name: String::new(),
            prompt: String::new(),
            skills: resolved_skills,
            mcp_servers: std::collections::HashMap::new(),
            auto_mode: false,
            interactive: false,
            permissions: crate::config::Permissions::Default,
            agent_type: None,
            claude_settings: None,
        })
    }

    fn local_catalog_entry_for(&self, name: &str) -> Option<SkillCatalogEntry> {
        self.index
            .skills
            .iter()
            .find(|skill| skill.name == name)
            .map(|skill| SkillCatalogEntry {
                name: skill.name.clone(),
                source: SkillSource::Local,
                source_id: BUILTIN_CATALOG_NANOSANDBOX.to_string(),
                description: skill.description.clone(),
                tags: skill.tags.clone(),
                local_path: Some(skill.path.clone()),
                source_url: None,
            })
    }

    fn load_remote_skill_catalog(&self) -> Vec<SkillCatalogEntry> {
        self.load_remote_skill_catalog_checked().0
    }

    /// Every source's list entries, in source order, and one message per
    /// source whose list could not be fetched or parsed (each is also
    /// logged). An empty URL is skipped without an error.
    fn load_remote_skill_catalog_checked(&self) -> (Vec<SkillCatalogEntry>, Vec<(String, String)>) {
        let mut entries = Vec::new();
        let mut errors = Vec::new();
        for source in &self.sources {
            let url = &source.url;
            if url.is_empty() {
                continue;
            }
            let limit = (!Self::is_builtin_catalog(&source.id)).then_some(CUSTOM_CATALOG_MAX_BYTES);
            let parsed = fetch_text_limited(url, self.http_timeout_secs, limit)
                .map_err(|e| format!("Failed to fetch skills catalog {url}: {e}"))
                .and_then(|raw| {
                    parse_skill_catalog(&raw)
                        .map_err(|e| format!("Failed to parse skills catalog {url}: {e}"))
                });
            match parsed {
                Ok(list) => {
                    for skill in list {
                        if skill.name.trim().is_empty() {
                            continue;
                        }
                        let kind = match (&skill.source_url, &skill.path) {
                            (Some(_), _) => SkillSource::Public,
                            (None, Some(_)) => SkillSource::Local,
                            (None, None) if source.id == BUILTIN_CATALOG_PUBLIC => {
                                SkillSource::Public
                            }
                            (None, None) => SkillSource::Local,
                        };
                        entries.push(SkillCatalogEntry {
                            name: skill.name,
                            source: kind,
                            source_id: source.id.clone(),
                            description: skill.description,
                            tags: skill.tags,
                            local_path: skill.path,
                            source_url: skill.source_url,
                        });
                    }
                }
                Err(msg) => {
                    warn!("{msg}");
                    errors.push((source.id.clone(), msg));
                }
            }
        }
        (entries, errors)
    }

    /// Where `entry`'s `path` is read from: its source's `base_url`, else
    /// the folder of its URL.
    fn raw_base_for(&self, entry: &SkillCatalogEntry) -> Result<String, String> {
        let source = self
            .sources
            .iter()
            .find(|s| s.id == entry.source_id)
            .ok_or_else(|| format!("The catalog of '{}' is not configured", entry.name))?;
        Ok(match source.base_url.as_deref().filter(|b| !b.is_empty()) {
            Some(base) => base.to_string(),
            None => url_folder(&source.url),
        })
    }

    fn resolve_local_skill_from_catalog_entry(
        &self,
        entry: &SkillCatalogEntry,
    ) -> Result<SkillDef, String> {
        let local_path = entry
            .local_path
            .as_deref()
            .ok_or_else(|| format!("Local skill '{}' missing path in metadata", entry.name))?;

        let registry = self
            .base_path
            .as_ref()
            .filter(|_| entry.source_id == BUILTIN_CATALOG_NANOSANDBOX);
        if let Some(base_path) = registry {
            let md_path = base_path.join(local_path);
            if md_path.exists() {
                let content = std::fs::read_to_string(&md_path).map_err(|e| {
                    format!("Failed to read skill file {}: {}", md_path.display(), e)
                })?;
                return parse_skill_markdown(&entry.name, &content);
            }
        }

        let base = self.raw_base_for(entry)?;
        let base_url = check_fetch_url(&base)?;
        let joined = format!(
            "{}/{}",
            base.trim_end_matches('/'),
            local_path.trim_start_matches('/')
        );
        // Parsed (so `..` is resolved) and kept on the base's host.
        let url = check_fetch_url(&joined)?;
        if url.scheme() != base_url.scheme()
            || url.host_str() != base_url.host_str()
            || url.port_or_known_default() != base_url.port_or_known_default()
        {
            return Err(format!(
                "Refused {joined}: a skill path must stay on its catalog's host"
            ));
        }
        let raw_url = url.to_string();
        let content = fetch_text(&raw_url, self.http_timeout_secs).map_err(|e| {
            format!(
                "Failed to fetch local skill '{}' from {}: {}",
                entry.name, raw_url, e
            )
        })?;
        parse_skill_markdown(&entry.name, &content)
    }

    fn resolve_public_skill_from_catalog_entry(
        &self,
        entry: &SkillCatalogEntry,
    ) -> Result<SkillDef, String> {
        let source_url = entry.source_url.as_deref().ok_or_else(|| {
            format!(
                "Public skill '{}' missing sourceUrl in metadata",
                entry.name
            )
        })?;

        let content = fetch_public_skill_markdown(source_url, &entry.name, self.http_timeout_secs)
            .map_err(|e| {
                format!(
                    "Failed to resolve public skill '{}' from {}: {}",
                    entry.name, source_url, e
                )
            })?;
        parse_skill_markdown(&entry.name, &content)
    }
}

fn select_skill_entry(name: &str, entries: &[SkillCatalogEntry]) -> Option<SkillCatalogEntry> {
    let mut matches: Vec<SkillCatalogEntry> = entries
        .iter()
        .filter(|entry| entry.name == name)
        .cloned()
        .collect();
    if matches.is_empty() {
        return None;
    }

    matches.sort_by(|a, b| {
        let rank_a = skill_source_rank(a.source);
        let rank_b = skill_source_rank(b.source);
        rank_a
            .cmp(&rank_b)
            .then_with(|| b.description.len().cmp(&a.description.len()))
            .then_with(|| b.tags.len().cmp(&a.tags.len()))
    });

    matches.into_iter().next()
}

fn skill_source_rank(source: SkillSource) -> u8 {
    match source {
        SkillSource::Local => 0,
        SkillSource::Public => 1,
    }
}

/// Parse a skills catalog list in either shape: a bare JSON array
/// (`[{...}]`) or an object wrapping it under `skills` (`{"skills": [...]}`,
/// the shape served by `openskills.space/api/skills`).
fn parse_skill_catalog(raw: &str) -> Result<Vec<CatalogListEntry>, String> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Shape {
        List(Vec<CatalogListEntry>),
        Wrapped { skills: Vec<CatalogListEntry> },
    }
    match serde_json::from_str::<Shape>(raw) {
        Ok(Shape::List(list)) | Ok(Shape::Wrapped { skills: list }) => Ok(list),
        Err(_) => Err(
            "not a skills list (a JSON array of {name, description, tags, path | sourceUrl}, or {\"skills\": [...]})"
                .to_string(),
        ),
    }
}

fn fetch_text(url: &str, timeout_secs: u64) -> Result<String, String> {
    fetch_text_limited(url, timeout_secs, None)
}

/// [`fetch_text`] refusing a body over `limit` bytes (`None`: ureq's own
/// limit).
fn fetch_text_limited(url: &str, timeout_secs: u64, limit: Option<u64>) -> Result<String, String> {
    let timeout = Duration::from_secs(timeout_secs.max(1));
    let agent = ureq::Agent::config_builder()
        .timeout_global(Some(timeout))
        .build()
        .new_agent();
    let mut response = agent
        .get(url)
        .call()
        .map_err(|e| format!("HTTP GET failed for {}: {}", url, e))?;

    let body = response.body_mut();
    let text = match limit {
        Some(max) => body.with_config().limit(max).read_to_string(),
        None => body.read_to_string(),
    };
    text.map_err(|e| format!("Failed to read response body for {}: {}", url, e))
}

fn fetch_public_skill_markdown(
    source_url: &str,
    skill_name: &str,
    timeout_secs: u64,
) -> Result<String, String> {
    let url = check_fetch_url(source_url)?;
    // A markdown file anywhere but github.com (raw.githubusercontent.com or
    // a custom catalog's own host) is fetched as is; github.com pages are
    // rewritten to raw files below.
    if url.host_str() != Some("github.com") && url.path().ends_with(".md") {
        return fetch_text(url.as_str(), timeout_secs);
    }

    let mut candidates: Vec<String> = Vec::new();

    if let Some(base) = github_tree_or_blob_to_raw_base(source_url) {
        candidates.push(format!("{}/SKILL.md", base));
        candidates.push(format!("{}/README.md", base));
        candidates.push(format!("{}/{}.md", base, skill_name));
        candidates.push(format!("{}/{}.md", base, skill_name.replace('-', "_")));
    } else if let Some(base) = github_repo_to_raw_base(source_url) {
        candidates.push(format!("{}/SKILL.md", base));
        candidates.push(format!("{}/README.md", base));
        candidates.push(format!("{}/{}.md", base, skill_name));
    }

    for candidate in candidates {
        match fetch_text(&candidate, timeout_secs) {
            Ok(content) => return Ok(content),
            Err(_) => continue,
        }
    }

    // Fallback: the upstream repo may have relocated the skill (e.g. into a
    // `plugins/<plugin>/skills/<name>/SKILL.md` layout), so the catalog's flat
    // path 404s. Ask the GitHub tree API for any `.../<name>/SKILL.md` entry.
    if let Some((owner, repo, branch, _path)) = parse_github_tree_url(source_url) {
        if let Some(path) = github_find_skill_path(&owner, &repo, &branch, skill_name, timeout_secs)
        {
            let raw_url = format!(
                "https://raw.githubusercontent.com/{}/{}/{}/{}",
                owner, repo, branch, path
            );
            if let Ok(content) = fetch_text(&raw_url, timeout_secs) {
                return Ok(content);
            }
        }
    }

    Err("No supported markdown entrypoint found for public skill source".to_string())
}

/// A URL the app may fetch for a skill, parsed: `https://` with any host,
/// or `http://` only to `localhost` / `127.0.0.1` (the rule custom catalog
/// URLs follow); no user info. Anything else is refused.
fn check_fetch_url(raw: &str) -> Result<url::Url, String> {
    let refused = || format!("Refused {raw}: use an https:// address (http:// only for localhost)");
    let url = url::Url::parse(raw).map_err(|_| refused())?;
    let host = url.host_str().unwrap_or_default();
    let allowed = match url.scheme() {
        "https" => !host.is_empty(),
        "http" => host == "localhost" || host == "127.0.0.1",
        _ => false,
    };
    if allowed && url.username().is_empty() && url.password().is_none() {
        Ok(url)
    } else {
        Err(refused())
    }
}

/// Parse `https://github.com/{owner}/{repo}/tree|blob/{branch}/{path}`.
fn parse_github_tree_url(url: &str) -> Option<(String, String, String, String)> {
    let trimmed = url.trim().trim_end_matches('/');
    let parts: Vec<&str> = trimmed.split('/').collect();
    if parts.len() < 7 || parts[2] != "github.com" || (parts[5] != "tree" && parts[5] != "blob") {
        return None;
    }
    Some((
        parts[3].to_string(),
        parts[4].to_string(),
        parts[6].to_string(),
        parts[7..].join("/"),
    ))
}

/// Search a GitHub repo tree for a `.../<skill_name>/SKILL.md` entry and return
/// its in-repo path. Lets skills survive upstream repo restructures.
fn github_find_skill_path(
    owner: &str,
    repo: &str,
    branch: &str,
    skill_name: &str,
    timeout_secs: u64,
) -> Option<String> {
    let url = format!(
        "https://api.github.com/repos/{}/{}/git/trees/{}?recursive=1",
        owner, repo, branch
    );
    let raw = fetch_text(&url, timeout_secs).ok()?;
    let tree: serde_json::Value = serde_json::from_str(&raw).ok()?;
    let suffix = format!("/{}/SKILL.md", skill_name);
    for entry in tree.get("tree")?.as_array()? {
        if let Some(p) = entry.get("path").and_then(|v| v.as_str()) {
            if p.ends_with(&suffix) {
                return Some(p.to_string());
            }
        }
    }
    None
}

fn github_tree_or_blob_to_raw_base(url: &str) -> Option<String> {
    let trimmed = url.trim().trim_end_matches('/');
    let parts: Vec<&str> = trimmed.split('/').collect();
    if parts.len() < 7 {
        return None;
    }
    if parts[2] != "github.com" {
        return None;
    }
    if parts[5] != "tree" && parts[5] != "blob" {
        return None;
    }
    let owner = parts[3];
    let repo = parts[4];
    let branch = parts[6];
    let path = if parts.len() > 7 {
        format!("/{}", parts[7..].join("/"))
    } else {
        String::new()
    };

    Some(format!(
        "https://raw.githubusercontent.com/{}/{}/{}{}",
        owner, repo, branch, path
    ))
}

fn github_repo_to_raw_base(url: &str) -> Option<String> {
    let trimmed = url.trim().trim_end_matches('/');
    let parts: Vec<&str> = trimmed.split('/').collect();
    if parts.len() < 5 {
        return None;
    }
    if parts[2] != "github.com" {
        return None;
    }
    let owner = parts[3];
    let repo = parts[4];
    Some(format!(
        "https://raw.githubusercontent.com/{}/{}/main",
        owner, repo
    ))
}

/// Parse a skill markdown file with YAML frontmatter.
///
/// Format:
/// ```text
/// ---
/// name: tdd
/// description: Test-driven development
/// version: "1.0"
/// tags: [testing, tdd]
/// ---
///
/// # Markdown content here
/// ```
pub fn parse_skill_markdown(fallback_name: &str, content: &str) -> Result<SkillDef, String> {
    let trimmed = content.trim();
    if !trimmed.starts_with("---") {
        // No frontmatter — treat entire content as the skill body
        return Ok(SkillDef {
            name: fallback_name.to_string(),
            description: String::new(),
            content: content.to_string(),
            version: String::new(),
            tags: Vec::new(),
            when_to_use: String::new(),
            allowed_tools: Vec::new(),
            user_invocable: None,
            paths: Vec::new(),
        });
    }

    // Find the closing ---
    let after_first = &trimmed[3..];
    let end_idx = after_first
        .find("\n---")
        .ok_or("Skill markdown has opening --- but no closing ---")?;

    let frontmatter = &after_first[..end_idx];
    let body = after_first[end_idx + 4..].trim_start();

    #[derive(Deserialize)]
    struct SkillFrontmatter {
        #[serde(default)]
        name: Option<String>,
        #[serde(default)]
        description: Option<String>,
        #[serde(default)]
        version: Option<String>,
        #[serde(default)]
        tags: Vec<String>,
        #[serde(default)]
        when_to_use: Option<String>,
        #[serde(default)]
        allowed_tools: Vec<String>,
        #[serde(default)]
        user_invocable: Option<bool>,
        #[serde(default)]
        paths: Vec<String>,
    }

    let fm: SkillFrontmatter = serde_yaml::from_str(frontmatter)
        .map_err(|e| format!("Failed to parse skill frontmatter: {}", e))?;

    Ok(SkillDef {
        name: fm.name.unwrap_or_else(|| fallback_name.to_string()),
        description: fm.description.unwrap_or_default(),
        content: body.to_string(),
        version: fm.version.unwrap_or_default(),
        tags: fm.tags,
        when_to_use: fm.when_to_use.unwrap_or_default(),
        allowed_tools: fm.allowed_tools,
        user_invocable: fm.user_invocable,
        paths: fm.paths,
    })
}

/// Resolve an AgentMcpRef into a McpServerConfig.
fn resolve_mcp_ref(
    mcp_ref: &AgentMcpRef,
    lookup: &dyn Fn(&str) -> Option<String>,
) -> Result<McpServerConfig, String> {
    let package = mcp_ref
        .package
        .as_ref()
        .ok_or_else(|| format!("MCP '{}' has no package specified", mcp_ref.name))?;

    // Determine runner command based on source/package
    let (command, args) = if package.starts_with('@') || package.contains('/') {
        // NPM package — use npx
        ("npx".to_string(), vec!["-y".to_string(), package.clone()])
    } else {
        // Python package — use uvx
        ("uvx".to_string(), vec![package.clone()])
    };

    // Expand env vars
    let mut env = HashMap::new();
    for (k, v) in &mcp_ref.env {
        match expand_env_vars_with(v, lookup) {
            Ok(expanded) => {
                env.insert(k.clone(), expanded);
            }
            Err(e) => {
                warn!(
                    "MCP '{}' env var '{}' expansion failed: {}",
                    mcp_ref.name, k, e
                );
            }
        }
    }

    Ok(McpServerConfig {
        command,
        args,
        env,
        enabled: true,
        ..Default::default()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::TempDir;

    fn create_test_registry() -> (TempDir, PathBuf) {
        let dir = TempDir::new().unwrap();
        let base = dir.path().to_path_buf();

        // index.json
        let index = r#"{
            "version": "1.0",
            "agents": [
                {
                    "name": "python-developer",
                    "description": "Python dev",
                    "tags": ["python"],
                    "skills": ["tdd", "git-workflow"],
                    "mcps": ["server-github"],
                    "path": "agents/python-developer.yaml"
                }
            ],
            "skills": [
                {
                    "name": "tdd",
                    "description": "TDD workflow",
                    "tags": ["testing"],
                    "path": "skills/tdd.md"
                },
                {
                    "name": "git-workflow",
                    "description": "Git workflow",
                    "tags": ["git"],
                    "path": "skills/git-workflow.md"
                }
            ]
        }"#;
        fs::write(base.join("index.json"), index).unwrap();

        // agents/
        fs::create_dir_all(base.join("agents")).unwrap();
        let agent_yaml = r#"
apiVersion: v1
kind: Agent
metadata:
  name: python-developer
  description: Senior Python developer
  tags: [python, backend]

spec:
  prompt: |
    You are a senior Python developer.

  skills:
    - tdd
    - git-workflow

  mcps:
    - name: server-github
      source: smithery
      package: "@modelcontextprotocol/server-github"
      env:
        GITHUB_PERSONAL_ACCESS_TOKEN: "test-token"
"#;
        fs::write(base.join("agents/python-developer.yaml"), agent_yaml).unwrap();

        // skills/
        fs::create_dir_all(base.join("skills")).unwrap();
        let tdd_md = r#"---
name: tdd
description: Test-driven development workflow
version: "1.0"
tags: [testing, tdd]
---

# Test-Driven Development

Follow the Red-Green-Refactor cycle.
"#;
        fs::write(base.join("skills/tdd.md"), tdd_md).unwrap();

        let git_md = r#"---
name: git-workflow
description: Git workflow best practices
version: "1.0"
tags: [git]
---

# Git Workflow

Use conventional commits.
"#;
        fs::write(base.join("skills/git-workflow.md"), git_md).unwrap();

        (dir, base)
    }

    /// Serve `routes` (path -> body) on localhost; 404 for anything else.
    fn serve(routes: Vec<(&'static str, String)>) -> String {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { continue };
                let mut buf = [0u8; 4096];
                let n = stream.read(&mut buf).unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let path = req.split_whitespace().nth(1).unwrap_or("").to_string();
                let (status, body) = match routes.iter().find(|(p, _)| *p == path) {
                    Some((_, b)) => ("200 OK", b.clone()),
                    None => ("404 Not Found", String::new()),
                };
                let _ = write!(
                    stream,
                    "HTTP/1.1 {}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    status,
                    body.len(),
                    body
                );
            }
        });
        base
    }

    #[test]
    fn list_catalog_merges_and_dedupes() {
        let (_dir, base) = create_test_registry();
        let server = serve(vec![
            (
                "/local.json",
                r#"[{"name":"tdd","description":"remote tdd","path":"skills/tdd.md"},
                    {"name":"remote-only","description":"r","path":"skills/r.md"}]"#
                    .to_string(),
            ),
            (
                "/public.json",
                r#"{"skills":[{"name":"git-workflow","description":"pub","tags":["git"],"sourceUrl":"https://example.com/x"},
                    {"name":"tdd","description":"pub tdd"}]}"#
                    .to_string(),
            ),
        ]);
        let client = AgentsRegistryClient::from_path(&base)
            .unwrap()
            .with_catalog_urls(
                &format!("{server}/public.json"),
                &format!("{server}/local.json"),
                &server,
            );
        let list = client.list_catalog();
        let names: Vec<(&str, &str)> = list
            .iter()
            .map(|s| (s.name.as_str(), s.source.as_str()))
            .collect();
        // The nanosandbox source: the local index first (tdd, git-workflow),
        // then remote-only (its remote tdd is a dupe); then the public
        // source's own rows (a name may be in two sources).
        assert_eq!(
            names,
            vec![
                ("tdd", "nanosandbox"),
                ("git-workflow", "nanosandbox"),
                ("remote-only", "nanosandbox"),
                ("git-workflow", "public"),
                ("tdd", "public"),
            ]
        );
        let tdd = &list[0];
        assert_eq!(tdd.source, "nanosandbox");
        assert_eq!(tdd.description, "TDD workflow");
        assert_eq!(tdd.local_path.as_deref(), Some("skills/tdd.md"));
        assert_eq!(list[1].source, "nanosandbox");
    }

    #[test]
    fn list_catalog_duplicate_name_matches_resolve_skill_choice() {
        let server = serve(vec![
            (
                "/local.json",
                r#"[{"name":"dup","description":"x","path":"a.md"},
                    {"name":"dup","description":"a much longer description","path":"b.md"},
                    {"name":"  ","description":"blank","path":"c.md"}]"#
                    .to_string(),
            ),
            ("/public.json", "[]".to_string()),
        ]);
        let client = AgentsRegistryClient::online_only().with_catalog_urls(
            &format!("{server}/public.json"),
            &format!("{server}/local.json"),
            &server,
        );
        let list = client.list_catalog();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].local_path.as_deref(), Some("b.md"));
    }

    #[test]
    fn list_catalog_skips_blank_local_index_names() {
        let (_dir, base) = create_test_registry();
        let idx = fs::read_to_string(base.join("index.json")).unwrap();
        let idx = idx.replacen(r#""name": "tdd""#, r#""name": " ""#, 1);
        fs::write(base.join("index.json"), idx).unwrap();
        let client = AgentsRegistryClient::from_path(&base)
            .unwrap()
            .with_catalog_urls("", "", "");
        let names: Vec<String> = client.list_catalog().into_iter().map(|s| s.name).collect();
        assert_eq!(names, vec!["git-workflow"]);
    }

    #[test]
    fn list_catalog_includes_public_entries() {
        let server = serve(vec![
            ("/local.json", "[]".to_string()),
            (
                "/public.json",
                r#"[{"name":"pub-skill","description":"d","tags":["a"],"sourceUrl":"https://example.com/s"}]"#
                    .to_string(),
            ),
        ]);
        let client = AgentsRegistryClient::online_only().with_catalog_urls(
            &format!("{server}/public.json"),
            &format!("{server}/local.json"),
            &server,
        );
        let list = client.list_catalog();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].source, "public");
        assert_eq!(list[0].url.as_deref(), Some("https://example.com/s"));
    }

    #[test]
    fn list_catalog_with_errors_names_each_failed_catalog() {
        let server = serve(vec![
            (
                "/local.json",
                r#"[{"name":"ok","description":"d","path":"skills/ok.md"}]"#.to_string(),
            ),
            ("/broken.json", "not json".to_string()),
        ]);
        // The public catalog is missing (404); the local one works.
        let client = AgentsRegistryClient::online_only().with_catalog_urls(
            &format!("{server}/missing.json"),
            &format!("{server}/local.json"),
            &server,
        );
        let (list, errors) = client.list_catalog_with_errors();
        assert_eq!(list.len(), 1);
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert_eq!(errors[0].0, "public");
        assert!(errors[0].1.contains("missing.json"), "{errors:?}");
        // A catalog that does not parse is an error too.
        let client = AgentsRegistryClient::online_only().with_catalog_urls(
            &format!("{server}/broken.json"),
            &format!("{server}/local.json"),
            &server,
        );
        let (_, errors) = client.list_catalog_with_errors();
        assert_eq!(errors.len(), 1, "{errors:?}");
        // An empty URL is no catalog, not an error.
        let client = AgentsRegistryClient::online_only().with_catalog_urls("", "", "");
        let (list, errors) = client.list_catalog_with_errors();
        assert!(list.is_empty() && errors.is_empty(), "{errors:?}");
    }

    #[test]
    fn fetch_catalog_skill_reads_local_path() {
        let (_dir, base) = create_test_registry();
        let client = AgentsRegistryClient::from_path(&base)
            .unwrap()
            .with_catalog_urls("", "", "");
        let entry = client
            .list_catalog()
            .into_iter()
            .find(|s| s.name == "tdd")
            .unwrap();
        let skill = client.fetch_catalog_skill(&entry).unwrap();
        assert!(skill
            .content
            .contains("Follow the Red-Green-Refactor cycle."));
        assert_eq!(skill.name, "tdd");
    }

    #[test]
    fn fetch_catalog_skill_fetches_remote_registry_path() {
        let server = serve(vec![("/skills/r.md", "# Remote\n\nbody text".to_string())]);
        let client = AgentsRegistryClient::online_only().with_catalog_urls("", "", &server);
        let entry = CatalogSkill {
            name: "r".into(),
            description: String::new(),
            tags: vec![],
            source: "nanosandbox".into(),
            url: None,
            local_path: Some("skills/r.md".into()),
        };
        let skill = client.fetch_catalog_skill(&entry).unwrap();
        assert!(skill.content.contains("body text"));
    }

    fn custom(id: &str, url: String, base_url: Option<String>) -> CatalogSourceConfig {
        CatalogSourceConfig {
            id: id.into(),
            name: format!("Source {id}"),
            url,
            base_url,
        }
    }

    #[test]
    fn custom_source_both_formats_parse() {
        let server = serve(vec![
            (
                "/reg/index.json",
                r#"[{"name":"reg-skill","description":"r","tags":["x"],"path":"skills/reg.md"},
                    {"name":"","description":"no name","path":"skills/none.md"}]"#
                    .to_string(),
            ),
            ("/reg/skills/reg.md", "# Reg\n\nfrom the folder".to_string()),
            (
                "/bare.json",
                r#"[{"name":"bare-skill","description":"b","sourceUrl":"https://example.com/b"}]"#
                    .to_string(),
            ),
            (
                "/wrapped.json",
                r#"{"skills":[{"name":"wrapped-skill","description":"w","tags":["t"],"sourceUrl":"https://example.com/w"}]}"#
                    .to_string(),
            ),
        ]);
        let client = AgentsRegistryClient::online_only().with_sources(vec![
            custom("a", format!("{server}/reg/index.json"), None),
            custom("b", format!("{server}/bare.json"), None),
            custom("c", format!("{server}/wrapped.json"), None),
        ]);
        let (list, errors) = client.list_catalog_with_errors();
        assert!(errors.is_empty(), "{errors:?}");
        let got: Vec<(&str, &str)> = list
            .iter()
            .map(|s| (s.name.as_str(), s.source.as_str()))
            .collect();
        assert_eq!(
            got,
            [
                ("reg-skill", "a"),
                ("bare-skill", "b"),
                ("wrapped-skill", "c")
            ]
        );
        assert_eq!(list[0].local_path.as_deref(), Some("skills/reg.md"));
        assert_eq!(list[0].tags, ["x"]);
        assert_eq!(list[1].url.as_deref(), Some("https://example.com/b"));
        assert_eq!(list[2].url.as_deref(), Some("https://example.com/w"));
        // A Nanosandbox-shape path is read relative to the URL's folder.
        let skill = client.fetch_catalog_skill(&list[0]).unwrap();
        assert!(skill.content.contains("from the folder"));

        // An explicit base_url wins over the folder.
        let server2 = serve(vec![
            (
                "/list.json",
                r#"[{"name":"x","description":"","path":"x.md"}]"#.to_string(),
            ),
            ("/files/x.md", "# X\n\nexplicit base".to_string()),
        ]);
        let client = AgentsRegistryClient::online_only().with_sources(vec![custom(
            "d",
            format!("{server2}/list.json"),
            Some(format!("{server2}/files/")),
        )]);
        let list = client.list_catalog();
        let skill = client.fetch_catalog_skill(&list[0]).unwrap();
        assert!(skill.content.contains("explicit base"));

        // Not a catalog: an error for that source, keyed by its id.
        let server3 = serve(vec![
            ("/obj.json", r#"{"other":1}"#.to_string()),
            ("/text.json", "hello".to_string()),
        ]);
        let client = AgentsRegistryClient::online_only().with_sources(vec![
            custom("e", format!("{server3}/obj.json"), None),
            custom("f", format!("{server3}/text.json"), None),
            custom("g", format!("{server3}/missing.json"), None),
        ]);
        let (list, errors) = client.list_catalog_with_errors();
        assert!(list.is_empty());
        let ids: Vec<&str> = errors.iter().map(|(id, _)| id.as_str()).collect();
        assert_eq!(ids, ["e", "f", "g"]);
    }

    #[test]
    fn custom_source_over_size_limit_is_refused() {
        let big = format!(
            r#"[{{"name":"x","description":"{}"}}]"#,
            "a".repeat(CUSTOM_CATALOG_MAX_BYTES as usize)
        );
        let server = serve(vec![("/big.json", big)]);
        let client = AgentsRegistryClient::online_only().with_sources(vec![custom(
            "big",
            format!("{server}/big.json"),
            None,
        )]);
        let (list, errors) = client.list_catalog_with_errors();
        assert!(list.is_empty());
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert_eq!(errors[0].0, "big");
    }

    /// [`serve`], counting every request in `hits`.
    fn serve_counted(
        routes: Vec<(&'static str, String)>,
        hits: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    ) -> String {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { continue };
                hits.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                let mut buf = [0u8; 4096];
                let n = stream.read(&mut buf).unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let path = req.split_whitespace().nth(1).unwrap_or("").to_string();
                let (status, body) = match routes.iter().find(|(p, _)| *p == path) {
                    Some((_, b)) => ("200 OK", b.clone()),
                    None => ("404 Not Found", String::new()),
                };
                let _ = write!(
                    stream,
                    "HTTP/1.1 {}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    status,
                    body.len(),
                    body
                );
            }
        });
        base
    }

    #[test]
    fn skill_fetch_urls_follow_the_catalog_url_rule() {
        for bad in [
            "http://169.254.169.254/x.md",
            "http://169.254.169.254/latest/raw.githubusercontent.com/x.md",
            "http://intranet/x.md",
            "http://192.168.1.1/raw.githubusercontent.com.md",
            "http://localhost@other.example/x.md",
            "file:///etc/passwd",
            "ftp://example.com/x.md",
            "not a url",
        ] {
            assert!(check_fetch_url(bad).is_err(), "{bad} was accepted");
        }
        for ok in [
            "https://raw.githubusercontent.com/o/r/main/skills/x/SKILL.md",
            "https://example.com/x.md",
            "http://localhost:8080/x.md",
            "http://127.0.0.1/x.md",
        ] {
            assert!(check_fetch_url(ok).is_ok(), "{ok} was refused");
        }

        // A sourceUrl outside the rule is refused before any request.
        let client = AgentsRegistryClient::online_only().with_sources(vec![custom(
            "c",
            "https://example.invalid/list.json".into(),
            None,
        )]);
        for url in [
            "http://169.254.169.254/latest/raw.githubusercontent.com/x.md",
            "http://intranet/x.md",
            "file:///etc/passwd",
        ] {
            let item = CatalogSkill {
                name: "x".into(),
                description: String::new(),
                tags: vec![],
                source: "c".into(),
                url: Some(url.into()),
                local_path: None,
            };
            let err = client.fetch_catalog_skill(&item).unwrap_err();
            assert!(err.contains("Refused"), "{url}: {err}");
        }

        // A direct `.md` sourceUrl on a host other than GitHub that passes
        // the rule (here a local server) is fetched as is and parsed.
        let hits = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let server = serve_counted(
            vec![(
                "/tdd/SKILL.md",
                "---\nname: tdd\ndescription: d\n---\n\n# TDD\n\nfrom a custom host".to_string(),
            )],
            hits.clone(),
        );
        let item = CatalogSkill {
            name: "tdd".into(),
            description: String::new(),
            tags: vec![],
            source: "c".into(),
            url: Some(format!("{server}/tdd/SKILL.md")),
            local_path: None,
        };
        let skill = client.fetch_catalog_skill(&item).unwrap();
        assert!(skill.content.contains("from a custom host"));
        assert_eq!(hits.load(std::sync::atomic::Ordering::SeqCst), 1);
        // A non-`.md` URL on another host is not guessed at (no request).
        let item = CatalogSkill {
            url: Some(format!("{server}/tdd")),
            ..item
        };
        assert!(client.fetch_catalog_skill(&item).is_err());
        assert_eq!(hits.load(std::sync::atomic::Ordering::SeqCst), 1);

        // A base_url outside the rule is refused for `path` entries.
        let client = AgentsRegistryClient::online_only().with_sources(vec![custom(
            "d",
            "https://example.invalid/list.json".into(),
            Some("http://intranet/skills".into()),
        )]);
        let item = CatalogSkill {
            name: "x".into(),
            description: String::new(),
            tags: vec![],
            source: "d".into(),
            url: None,
            local_path: Some("x.md".into()),
        };
        let err = client.fetch_catalog_skill(&item).unwrap_err();
        assert!(err.contains("Refused"), "{err}");
    }

    #[test]
    fn skill_path_stays_on_the_base_host() {
        let hits = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let server = serve_counted(
            vec![("/other/x.md", "# X\n\nsame host".to_string())],
            hits.clone(),
        );
        let client = AgentsRegistryClient::online_only().with_sources(vec![custom(
            "d",
            format!("{server}/reg/list.json"),
            None,
        )]);
        let item = |path: &str| CatalogSkill {
            name: "x".into(),
            description: String::new(),
            tags: vec![],
            source: "d".into(),
            url: None,
            local_path: Some(path.into()),
        };
        // `..` is resolved, on the same host.
        let skill = client.fetch_catalog_skill(&item("../other/x.md")).unwrap();
        assert!(skill.content.contains("same host"));
        let skill = client
            .fetch_catalog_skill(&item("../../../other/x.md"))
            .unwrap();
        assert!(skill.content.contains("same host"));
        // A path that names another host stays a path on this one.
        for p in [
            "//169.254.169.254/x.md",
            "http://169.254.169.254/x.md",
            "@169.254.169.254/x.md",
        ] {
            let before = hits.load(std::sync::atomic::Ordering::SeqCst);
            assert!(client.fetch_catalog_skill(&item(p)).is_err(), "{p}");
            assert_eq!(
                hits.load(std::sync::atomic::Ordering::SeqCst),
                before + 1,
                "{p} went to another host"
            );
        }
    }

    #[test]
    fn cli_resolve_unchanged() {
        // The default client lists the two built-ins, in this order.
        let client = AgentsRegistryClient::online_only();
        let ids: Vec<&str> = client.sources().iter().map(|s| s.id.as_str()).collect();
        assert_eq!(ids, [BUILTIN_CATALOG_NANOSANDBOX, BUILTIN_CATALOG_PUBLIC]);
        assert_eq!(client.sources()[0].name, "Nanosandbox");
        assert_eq!(client.sources()[1].name, "Public");
        assert!(AgentsRegistryClient::is_builtin_catalog("public"));
        assert!(!AgentsRegistryClient::is_builtin_catalog(
            "0123456789abcdef"
        ));

        // resolve_skill goes through the built-ins: the nanosandbox catalog
        // (path under the raw base) wins over the public one.
        let server = serve(vec![
            (
                "/local.json",
                r#"[{"name":"tdd","description":"d","path":"skills/tdd.md"}]"#.to_string(),
            ),
            (
                "/public.json",
                r#"{"skills":[{"name":"tdd","description":"a longer public description","sourceUrl":"https://example.invalid/tdd"}]}"#
                    .to_string(),
            ),
            ("/skills/tdd.md", "# TDD\n\nfrom the registry".to_string()),
        ]);
        let client = AgentsRegistryClient::online_only().with_catalog_urls(
            &format!("{server}/public.json"),
            &format!("{server}/local.json"),
            &server,
        );
        let skill = client.resolve_skill("tdd").unwrap();
        assert!(skill.content.contains("from the registry"));
        assert!(client
            .resolve_skill("missing")
            .unwrap_err()
            .contains("not found in skill metadata catalog"));
        // A local registry still wins first.
        let (_dir, base) = create_test_registry();
        let client = AgentsRegistryClient::from_path(&base)
            .unwrap()
            .with_catalog_urls("", "", "");
        let skill = client.resolve_skill("tdd").unwrap();
        assert!(skill.content.contains("Red-Green-Refactor"));
    }

    #[test]
    fn test_from_path() {
        let (_dir, base) = create_test_registry();
        let client = AgentsRegistryClient::from_path(&base).unwrap();
        assert_eq!(client.list_agents().len(), 1);
        assert_eq!(client.list_skills().len(), 2);
    }

    #[test]
    fn test_from_path_missing_index() {
        let dir = TempDir::new().unwrap();
        let result = AgentsRegistryClient::from_path(dir.path());
        assert!(result.is_err());
        assert!(result.unwrap_err().contains("index not found"));
    }

    #[test]
    fn test_resolve_agent() {
        let (_dir, base) = create_test_registry();
        let client = AgentsRegistryClient::from_path(&base).unwrap();
        let agent = client.resolve_agent("python-developer").unwrap();

        assert_eq!(agent.name, "python-developer");
        assert!(agent.prompt.contains("senior Python developer"));
        assert_eq!(agent.skills, vec!["tdd", "git-workflow"]);
        assert_eq!(agent.mcps.len(), 1);
        assert_eq!(agent.mcps[0].name, "server-github");
    }

    #[test]
    fn test_resolve_agent_not_found() {
        let (_dir, base) = create_test_registry();
        let client = AgentsRegistryClient::from_path(&base).unwrap();
        let result = client.resolve_agent("nonexistent");
        assert!(result.is_err());
        assert!(result.unwrap_err().contains("not found"));
    }

    #[test]
    fn test_resolve_skill() {
        let (_dir, base) = create_test_registry();
        let client = AgentsRegistryClient::from_path(&base).unwrap();
        let skill = client.resolve_skill("tdd").unwrap();

        assert_eq!(skill.name, "tdd");
        assert_eq!(skill.description, "Test-driven development workflow");
        assert_eq!(skill.version, "1.0");
        assert!(skill.content.contains("Red-Green-Refactor"));
        assert!(skill.tags.contains(&"testing".to_string()));
    }

    #[test]
    fn test_resolve_skill_not_found() {
        let (_dir, base) = create_test_registry();
        let client = AgentsRegistryClient::from_path(&base).unwrap();
        let result = client.resolve_skill("nonexistent");
        assert!(result.is_err());
        assert!(result
            .unwrap_err()
            .contains("not found in skill metadata catalog"));
    }

    #[test]
    fn test_select_skill_entry_prefers_local_source() {
        let entries = vec![
            SkillCatalogEntry {
                name: "tdd".to_string(),
                source: SkillSource::Public,
                source_id: "public".to_string(),
                description: "public".to_string(),
                tags: vec!["public".to_string()],
                local_path: None,
                source_url: Some("https://example.com/public".to_string()),
            },
            SkillCatalogEntry {
                name: "tdd".to_string(),
                source: SkillSource::Local,
                source_id: "nanosandbox".to_string(),
                description: "local".to_string(),
                tags: vec!["local".to_string()],
                local_path: Some("skills/tdd.md".to_string()),
                source_url: None,
            },
        ];

        let selected = select_skill_entry("tdd", &entries).unwrap();
        assert_eq!(selected.source, SkillSource::Local);
    }

    #[test]
    fn test_github_tree_to_raw_base() {
        let url = "https://github.com/anthropics/skills/tree/main/skills/frontend-design";
        let raw = github_tree_or_blob_to_raw_base(url).unwrap();
        assert_eq!(
            raw,
            "https://raw.githubusercontent.com/anthropics/skills/main/skills/frontend-design"
        );
    }

    #[test]
    fn test_resolve_full() {
        let (_dir, base) = create_test_registry();
        let client = AgentsRegistryClient::from_path(&base).unwrap();
        let resolved = client.resolve_full("python-developer", &[]).unwrap();

        assert_eq!(resolved.agent_name, "python-developer");
        assert!(resolved.prompt.contains("senior Python developer"));
        assert_eq!(resolved.skills.len(), 2);
        assert!(resolved.mcp_servers.contains_key("server-github"));

        let github = &resolved.mcp_servers["server-github"];
        assert_eq!(github.command, "npx");
        assert!(github
            .args
            .contains(&"@modelcontextprotocol/server-github".to_string()));
    }

    #[test]
    fn test_resolve_full_with_extra_skills() {
        let (_dir, base) = create_test_registry();
        let client = AgentsRegistryClient::from_path(&base).unwrap();
        // "tdd" is already in the agent's skills, "git-workflow" is also already there
        // Adding an extra duplicate should not double-add
        let resolved = client
            .resolve_full("python-developer", &["tdd".to_string()])
            .unwrap();
        assert_eq!(resolved.skills.len(), 2);
    }

    #[test]
    fn test_resolve_full_unknown_skill_is_err() {
        let (_dir, base) = create_test_registry();
        let client = AgentsRegistryClient::from_path(&base).unwrap();
        let result =
            client.resolve_full("python-developer", &["definitely-not-a-skill".to_string()]);
        assert!(result.is_err());
        assert!(result.unwrap_err().contains("definitely-not-a-skill"));
    }

    #[test]
    fn test_resolve_skills_only_unknown_skill_is_err() {
        let (_dir, base) = create_test_registry();
        let client = AgentsRegistryClient::from_path(&base).unwrap();
        let result = client.resolve_skills_only(&["definitely-not-a-skill".to_string()]);
        assert!(result.is_err());
        assert!(result.unwrap_err().contains("definitely-not-a-skill"));
    }

    #[test]
    fn test_parse_skill_markdown_with_frontmatter() {
        let content = r#"---
name: test-skill
description: A test skill
version: "2.0"
tags: [a, b]
---

# Content

Body here.
"#;
        let skill = parse_skill_markdown("fallback", content).unwrap();
        assert_eq!(skill.name, "test-skill");
        assert_eq!(skill.description, "A test skill");
        assert_eq!(skill.version, "2.0");
        assert!(skill.content.contains("Body here."));
    }

    #[test]
    fn test_parse_skill_markdown_no_frontmatter() {
        let content = "# Just markdown\n\nNo frontmatter here.";
        let skill = parse_skill_markdown("my-skill", content).unwrap();
        assert_eq!(skill.name, "my-skill");
        assert!(skill.content.contains("No frontmatter here."));
    }

    #[test]
    fn test_resolve_mcp_ref_npm() {
        let mcp_ref = AgentMcpRef {
            name: "github".to_string(),
            source: "smithery".to_string(),
            package: Some("@modelcontextprotocol/server-github".to_string()),
            env: HashMap::new(),
        };
        let config = resolve_mcp_ref(&mcp_ref, &|n| std::env::var(n).ok()).unwrap();
        assert_eq!(config.command, "npx");
        assert_eq!(
            config.args,
            vec!["-y", "@modelcontextprotocol/server-github"]
        );
        assert!(config.enabled);
    }

    #[test]
    fn test_resolve_mcp_ref_python() {
        let mcp_ref = AgentMcpRef {
            name: "fetch".to_string(),
            source: "official".to_string(),
            package: Some("mcp-server-fetch".to_string()),
            env: HashMap::new(),
        };
        let config = resolve_mcp_ref(&mcp_ref, &|n| std::env::var(n).ok()).unwrap();
        assert_eq!(config.command, "uvx");
        assert_eq!(config.args, vec!["mcp-server-fetch"]);
    }

    #[test]
    fn test_resolve_mcp_ref_no_package() {
        let mcp_ref = AgentMcpRef {
            name: "test".to_string(),
            source: "custom".to_string(),
            package: None,
            env: HashMap::new(),
        };
        let result = resolve_mcp_ref(&mcp_ref, &|n| std::env::var(n).ok());
        assert!(result.is_err());
    }

    #[test]
    fn test_skill_def_serialization() {
        let skill = SkillDef {
            name: "tdd".to_string(),
            description: "Test-driven development".to_string(),
            content: "# TDD\n\nRed-green-refactor.".to_string(),
            version: "1.0".to_string(),
            tags: vec!["testing".to_string()],
            when_to_use: String::new(),
            allowed_tools: Vec::new(),
            user_invocable: None,
            paths: Vec::new(),
        };
        let json = serde_json::to_string(&skill).unwrap();
        let parsed: SkillDef = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed.name, "tdd");
        assert_eq!(parsed.content, "# TDD\n\nRed-green-refactor.");
    }

    #[test]
    fn test_resolved_agent_config_serialization() {
        let config = ResolvedAgentConfig {
            agent_name: "python-developer".to_string(),
            prompt: "You are a Python developer.".to_string(),
            skills: vec![SkillDef {
                name: "tdd".to_string(),
                description: "TDD".to_string(),
                content: "# TDD".to_string(),
                version: "1.0".to_string(),
                tags: vec![],
                when_to_use: String::new(),
                allowed_tools: Vec::new(),
                user_invocable: None,
                paths: Vec::new(),
            }],
            mcp_servers: HashMap::new(),
            auto_mode: false,
            interactive: false,
            permissions: crate::config::Permissions::Default,
            agent_type: None,
            claude_settings: None,
        };
        let json = serde_json::to_string(&config).unwrap();
        let parsed: ResolvedAgentConfig = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed.agent_name, "python-developer");
        assert_eq!(parsed.skills.len(), 1);
    }
}
