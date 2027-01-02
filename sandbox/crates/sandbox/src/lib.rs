//! Sandbox SDK - Agent-aware sandbox management
//!
//! This crate wraps the `runtime` runtime with agent-specific
//! functionality including MCP server management, skill injection,
//! agent lifecycle control, and session management.
//!
//! # Architecture
//!
//! - `runtime` (runtime repo): Pure VM engine - microVM, OCI images, containerization
//! - `sandbox` (this crate): Agent SDK - sandbox.yml, agent config, MCP, skills, sessions
//!
//! # In your own program
//!
//! Call [`clone_worker::run_if_asked`] first in `main`. A sandbox's work is
//! saved by a second process of your program, with limits on time and memory;
//! that call is where it begins. Without it saves have no limits, and a warning
//! says so.
//!
//! ```no_run
//! // First in `main`:
//! sandbox::clone_worker::run_if_asked();
//! ```

#![allow(missing_docs)]
#![warn(clippy::all)]

#[cfg(feature = "vm")]
pub mod agent_sandbox;
pub mod agents_registry;
mod big_blob;
mod bring;
pub mod clone_git;
pub mod clone_worker;
pub mod config;
pub mod deploy;
mod embedded;
pub mod error;
pub mod folder_repo;
pub mod gathered;
pub mod guest_end;
mod lfs;
pub mod looks;
pub mod project;
pub mod projects;
pub mod providers;
#[cfg(feature = "vm")]
pub mod sandbox;
pub mod secrets;
pub mod session;
pub mod settings;
pub mod user_repo;

// Re-exports of FFI-free config types (always available).
// Note: SandboxConfig is intentionally NOT re-exported at the top level;
// nanosandbox::SandboxConfig is the agent-layer AgentSandboxConfig (see below).
pub use runtime_config::{
    Mount, MountType, NetworkConfig, NetworkMode, NetworkScope, PortMapping, ProjectConfig,
    RegistryConfig, WorkspaceMode,
};

// Re-exports from runtime (libkrun-backed; `vm` feature only).
#[cfg(feature = "vm")]
pub use runtime::{
    ImageManager, ImageRef, OciBundle, ProgressFn, PulledImage, Runtime, SandboxInfo,
    SandboxRegistry, SandboxStatus,
};

// Re-exports from gateway (exec types, secrets, client).
pub use gateway::{encrypt_payload, EncryptedPayload, SecretManifest};
pub use gateway::{ExecOptions, ExecResult, GatewayClient, OutputChunk, Stream};

// VM boot subprocess entry point (macOS HVF workaround — re-invokes nanosb as a
// clean single-threaded process before Tokio starts, so hv_vm_create() succeeds).
// Unix only: it belongs to the libkrun driver, which Windows does not have.
#[cfg(all(feature = "vm", unix))]
pub use runtime::runtime::handle_boot_vm_subprocess;

// System prerequisite validation (KVM/HVF availability checks).
#[cfg(feature = "vm")]
pub mod validation {
    pub use runtime::runtime::validation::{
        validate_runtime_prerequisites_detailed, CheckOutcome, CheckStatus, ValidationResult,
    };
}

// The public Sandbox type is AgentSandbox — has MCP/skills/bootstrap methods.
// The inner vm-level sandbox is accessible via AgentSandbox::inner().
#[cfg(feature = "vm")]
pub use crate::agent_sandbox::AgentSandbox as Sandbox;
pub use crate::project::{
    BranchStrategy, CloneTarget, GitRepo, LooseSkipReason, ProjectLayout, ProjectMount,
    SkippedLooseItem,
};

// Re-exports from this crate
pub use agents_registry::{
    parse_skill_markdown, AgentsRegistryClient, CatalogSkill, CatalogSourceConfig,
    BUILTIN_CATALOG_NANOSANDBOX, BUILTIN_CATALOG_PUBLIC, CUSTOM_CATALOG_MAX_BYTES,
};
pub use config::{
    agent_compute_for, agent_defaults_path, load_agent_defaults, normalize_image,
    AgentComputeDefaults, AgentDefinition, AgentMcpRef, AgentSandboxConfig,
    AgentSandboxConfigBuilder, AgentType, HomeOwner, HomeVolume, McpServerConfig, McpTransport,
    OtherHome, Permissions, ResolvedAgentConfig, SkillDef,
};
// SandboxConfig at the nanosandbox level = the agent-aware config (includes agent, skills, mcp etc.)
pub use config::file::{
    apply_cli_overrides, find_sandbox_file, load_sandbox_file, load_sandbox_files,
    load_sandbox_files_isolated, manifest_sandbox, resolve_sandbox_configs,
    resolve_sandbox_configs_isolated, sandbox_file_listed, whole_config_file, EnvFileVars,
    SandboxFile,
};
pub use config::AgentSandboxConfig as SandboxConfig;
pub use error::{Error, Result};
pub use projects::{ProjectEntry, ProjectRegistry};
pub use session::Session;
pub use settings::UserSettings;
