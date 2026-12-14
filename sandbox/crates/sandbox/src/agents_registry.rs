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

/// Where a catalog skill comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CatalogSource {
    /// The nanosandbox registry (local `index.json` or the hosted
    /// `skills-local.json`).
    Nanosandbox,
    /// The public catalog (`openskills.space`).
    Public,
}

/// One entry of the merged skill catalog.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CatalogSkill {
    pub name: String,
    pub description: String,
    pub tags: Vec<String>,
    pub source: CatalogSource,
    /// Public skills: the upstream source URL.
    pub url: Option<String>,
    /// Nanosandbox skills: the path inside the registry.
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
    source: SkillSource,
    description: String,
    tags: Vec<String>,
    local_path: Option<String>,
    source_url: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
struct PublicSkillCatalogEntry {
    #[serde(default)]
    name: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    tags: Vec<String>,
    #[serde(default, rename = "sourceUrl")]
    source_url: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
struct RemoteLocalSkillCatalogEntry {
    #[serde(default)]
    name: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    tags: Vec<String>,
    #[serde(default)]
    path: Option<String>,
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
    public_skills_catalog_url: String,
    remote_local_skills_catalog_url: String,
    local_skills_raw_base_url: String,
    http_timeout_secs: u64,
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
            public_skills_catalog_url: std::env::var("NANOSB_SKILLS_PUBLIC_CATALOG_URL")
                .unwrap_or_else(|_| DEFAULT_PUBLIC_SKILLS_CATALOG_URL.to_string()),
            remote_local_skills_catalog_url: std::env::var("NANOSB_SKILLS_LOCAL_CATALOG_URL")
                .unwrap_or_else(|_| DEFAULT_REMOTE_LOCAL_SKILLS_CATALOG_URL.to_string()),
            local_skills_raw_base_url: std::env::var("NANOSB_LOCAL_SKILLS_RAW_BASE_URL")
                .unwrap_or_else(|_| DEFAULT_LOCAL_SKILLS_RAW_BASE_URL.to_string()),
            http_timeout_secs: std::env::var("NANOSB_SKILLS_HTTP_TIMEOUT_SECS")
                .ok()
                .and_then(|v| v.parse::<u64>().ok())
                .filter(|v| *v > 0)
                .unwrap_or(DEFAULT_HTTP_TIMEOUT_SECS),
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
        if let Some(home) = dirs::home_dir() {
            let p = home.join(".nanosandbox").join("registries");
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
            public_skills_catalog_url: std::env::var("NANOSB_SKILLS_PUBLIC_CATALOG_URL")
                .unwrap_or_else(|_| DEFAULT_PUBLIC_SKILLS_CATALOG_URL.to_string()),
            remote_local_skills_catalog_url: std::env::var("NANOSB_SKILLS_LOCAL_CATALOG_URL")
                .unwrap_or_else(|_| DEFAULT_REMOTE_LOCAL_SKILLS_CATALOG_URL.to_string()),
            local_skills_raw_base_url: std::env::var("NANOSB_LOCAL_SKILLS_RAW_BASE_URL")
                .unwrap_or_else(|_| DEFAULT_LOCAL_SKILLS_RAW_BASE_URL.to_string()),
            http_timeout_secs: std::env::var("NANOSB_SKILLS_HTTP_TIMEOUT_SECS")
                .ok()
                .and_then(|v| v.parse::<u64>().ok())
                .filter(|v| *v > 0)
                .unwrap_or(DEFAULT_HTTP_TIMEOUT_SECS),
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

    /// Override the catalog and raw-file URLs (the defaults come from the
    /// `NANOSB_SKILLS_*` environment variables).
    pub fn with_catalog_urls(
        mut self,
        public_catalog: &str,
        local_catalog: &str,
        local_raw_base: &str,
    ) -> Self {
        self.public_skills_catalog_url = public_catalog.to_string();
        self.remote_local_skills_catalog_url = local_catalog.to_string();
        self.local_skills_raw_base_url = local_raw_base.to_string();
        self
    }

    /// Every catalog entry: the local index first, then the hosted
    /// nanosandbox catalog, then the public one. Deduplicated by name, the
    /// first occurrence wins. A catalog that cannot be fetched is skipped.
    pub fn list_catalog(&self) -> Vec<CatalogSkill> {
        self.list_catalog_with_errors().0
    }

    /// [`list_catalog`](Self::list_catalog) and, for each remote catalog
    /// that could not be fetched or parsed, which one and why (empty when
    /// every configured catalog was read; an empty URL is no catalog).
    pub fn list_catalog_with_errors(&self) -> (Vec<CatalogSkill>, Vec<(CatalogSource, String)>) {
        let (remote, errors) = self.load_remote_skill_catalog_checked();
        let mut seen = std::collections::HashSet::new();
        // Local index names first, then remote names in catalog order; each
        // name shows the entry `resolve_skill` would install.
        let names: Vec<String> = self
            .index
            .skills
            .iter()
            .map(|s| s.name.clone())
            .chain(remote.iter().map(|e| e.name.clone()))
            .filter(|n| !n.trim().is_empty())
            .collect();
        let list = names
            .into_iter()
            .filter(|n| seen.insert(n.clone()))
            .filter_map(|n| {
                self.local_catalog_entry_for(&n)
                    .or_else(|| select_skill_entry(&n, &remote))
            })
            .map(|e| CatalogSkill {
                name: e.name,
                description: e.description,
                tags: e.tags,
                source: match e.source {
                    SkillSource::Local => CatalogSource::Nanosandbox,
                    SkillSource::Public => CatalogSource::Public,
                },
                url: e.source_url,
                local_path: e.local_path,
            })
            .collect();
        (list, errors)
    }

    /// Download one catalog skill's markdown and parse it.
    pub fn fetch_catalog_skill(&self, skill: &CatalogSkill) -> Result<SkillDef, String> {
        let entry = SkillCatalogEntry {
            name: skill.name.clone(),
            source: match skill.source {
                CatalogSource::Nanosandbox => SkillSource::Local,
                CatalogSource::Public => SkillSource::Public,
            },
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
            match self.resolve_skill(name) {
                Ok(skill) => skills.push(skill),
                Err(e) => return Err(e),
            }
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
            match self.resolve_skill(name) {
                Ok(skill) => resolved_skills.push(skill),
                Err(e) => return Err(e),
            }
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
                description: skill.description.clone(),
                tags: skill.tags.clone(),
                local_path: Some(skill.path.clone()),
                source_url: None,
            })
    }

    fn load_remote_skill_catalog(&self) -> Vec<SkillCatalogEntry> {
        self.load_remote_skill_catalog_checked().0
    }

    /// The hosted nanosandbox catalog then the public one, and one message
    /// per catalog that could not be fetched or parsed (each is also
    /// logged). An empty URL is skipped without an error.
    fn load_remote_skill_catalog_checked(
        &self,
    ) -> (Vec<SkillCatalogEntry>, Vec<(CatalogSource, String)>) {
        let mut entries = Vec::new();
        let mut errors = Vec::new();

        let url = &self.remote_local_skills_catalog_url;
        if !url.is_empty() {
            match fetch_text(url, self.http_timeout_secs) {
                Ok(raw) => match serde_json::from_str::<Vec<RemoteLocalSkillCatalogEntry>>(&raw) {
                    Ok(remote_local_entries) => {
                        for skill in remote_local_entries {
                            if skill.name.trim().is_empty() {
                                continue;
                            }
                            entries.push(SkillCatalogEntry {
                                name: skill.name,
                                source: SkillSource::Local,
                                description: skill.description,
                                tags: skill.tags,
                                local_path: skill.path,
                                source_url: None,
                            });
                        }
                    }
                    Err(e) => {
                        let msg = format!("Failed to parse remote local skills catalog {url}: {e}");
                        warn!("{msg}");
                        errors.push((CatalogSource::Nanosandbox, msg));
                    }
                },
                Err(e) => {
                    let msg = format!("Failed to fetch remote local skills catalog {url}: {e}");
                    warn!("{msg}");
                    errors.push((CatalogSource::Nanosandbox, msg));
                }
            }
        }

        let url = &self.public_skills_catalog_url;
        if !url.is_empty() {
            match fetch_text(url, self.http_timeout_secs) {
                Ok(raw) => match parse_public_skill_catalog(&raw) {
                    Some(public_entries) => {
                        for skill in public_entries {
                            if skill.name.trim().is_empty() {
                                continue;
                            }
                            entries.push(SkillCatalogEntry {
                                name: skill.name,
                                source: SkillSource::Public,
                                description: skill.description,
                                tags: skill.tags,
                                local_path: None,
                                source_url: skill.source_url,
                            });
                        }
                    }
                    None => {
                        let msg = format!("Failed to parse public skills catalog {url}");
                        warn!("{msg}");
                        errors.push((CatalogSource::Public, msg));
                    }
                },
                Err(e) => {
                    let msg = format!("Failed to fetch public skills catalog {url}: {e}");
                    warn!("{msg}");
                    errors.push((CatalogSource::Public, msg));
                }
            }
        }

        (entries, errors)
    }

    fn resolve_local_skill_from_catalog_entry(
        &self,
        entry: &SkillCatalogEntry,
    ) -> Result<SkillDef, String> {
        let local_path = entry
            .local_path
            .as_deref()
            .ok_or_else(|| format!("Local skill '{}' missing path in metadata", entry.name))?;

        if let Some(base_path) = &self.base_path {
            let md_path = base_path.join(local_path);
            if md_path.exists() {
                let content = std::fs::read_to_string(&md_path).map_err(|e| {
                    format!("Failed to read skill file {}: {}", md_path.display(), e)
                })?;
                return parse_skill_markdown(&entry.name, &content);
            }
        }

        let raw_url = format!(
            "{}/{}",
            self.local_skills_raw_base_url.trim_end_matches('/'),
            local_path.trim_start_matches('/')
        );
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

/// Parse a public skills catalog.
///
/// Accepts either a bare JSON array (`[{...}]`, the shape hosted on the docs
/// site) or an object wrapping the array under `skills` (`{"skills": [{...}]}`,
/// the shape served by `openskills.space/api/skills`).
fn parse_public_skill_catalog(raw: &str) -> Option<Vec<PublicSkillCatalogEntry>> {
    if let Ok(list) = serde_json::from_str::<Vec<PublicSkillCatalogEntry>>(raw) {
        return Some(list);
    }
    #[derive(Deserialize)]
    struct Wrapper {
        #[serde(default)]
        skills: Vec<PublicSkillCatalogEntry>,
    }
    serde_json::from_str::<Wrapper>(raw).ok().map(|w| w.skills)
}

fn fetch_text(url: &str, timeout_secs: u64) -> Result<String, String> {
    let timeout = Duration::from_secs(timeout_secs.max(1));
    let agent = ureq::Agent::config_builder()
        .timeout_global(Some(timeout))
        .build()
        .new_agent();
    let mut response = agent
        .get(url)
        .call()
        .map_err(|e| format!("HTTP GET failed for {}: {}", url, e))?;

    response
        .body_mut()
        .read_to_string()
        .map_err(|e| format!("Failed to read response body for {}: {}", url, e))
}

fn fetch_public_skill_markdown(
    source_url: &str,
    skill_name: &str,
    timeout_secs: u64,
) -> Result<String, String> {
    if source_url.contains("raw.githubusercontent.com") && source_url.ends_with(".md") {
        return fetch_text(source_url, timeout_secs);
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
        let names: Vec<&str> = list.iter().map(|s| s.name.as_str()).collect();
        // Local index first (tdd, git-workflow), then remote-only; public dupes dropped.
        assert_eq!(names, vec!["tdd", "git-workflow", "remote-only"]);
        let tdd = &list[0];
        assert_eq!(tdd.source, CatalogSource::Nanosandbox);
        assert_eq!(tdd.description, "TDD workflow");
        assert_eq!(tdd.local_path.as_deref(), Some("skills/tdd.md"));
        assert_eq!(list[1].source, CatalogSource::Nanosandbox);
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
        assert_eq!(list[0].source, CatalogSource::Public);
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
        assert_eq!(errors[0].0, CatalogSource::Public);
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
            source: CatalogSource::Nanosandbox,
            url: None,
            local_path: Some("skills/r.md".into()),
        };
        let skill = client.fetch_catalog_skill(&entry).unwrap();
        assert!(skill.content.contains("body text"));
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
                description: "public".to_string(),
                tags: vec!["public".to_string()],
                local_path: None,
                source_url: Some("https://example.com/public".to_string()),
            },
            SkillCatalogEntry {
                name: "tdd".to_string(),
                source: SkillSource::Local,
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
