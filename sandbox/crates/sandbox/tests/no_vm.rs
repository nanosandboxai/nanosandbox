//! The `sandbox` crate must plan deployments without linking libkrun.
#![cfg(not(feature = "vm"))]

use sandbox::config::{AgentSandboxConfig, AgentType, Permissions, ResolvedAgentConfig};
use sandbox::deploy::DeployPlanner;
use std::collections::HashMap;

#[test]
fn plans_claude_without_vm() {
    let tmp = tempfile::tempdir().unwrap();
    let mut config = AgentSandboxConfig::default();
    config.agent_type = Some(AgentType::Claude);
    config.sandbox.name = "no-vm".to_string();
    let resolved = ResolvedAgentConfig {
        agent_name: "claude".to_string(),
        prompt: String::new(),
        skills: Vec::new(),
        mcp_servers: HashMap::new(),
        auto_mode: false,
        interactive: false,
        permissions: Permissions::Default,
        agent_type: Some(AgentType::Claude),
        claude_settings: None,
    };

    let plan = DeployPlanner::plan(&config, &resolved, tmp.path(), None).unwrap();
    assert_eq!(plan.agent_command.binary, "claude");
}
