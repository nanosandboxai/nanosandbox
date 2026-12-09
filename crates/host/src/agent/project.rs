//! Project mount (git clone --local) setup for an agent sandbox.

/// Set up the project mount declared by `config.project`, if any.
///
/// Runs on a copy of `config` (the caller's config is left untouched, as the
/// TUI has always done) and returns the `ProjectMount` whose lifecycle the
/// caller owns (`teardown()` when the sandbox goes away). Errors read
/// `Failed to create sandbox: <reason>`, matching the `vm` wrapper
/// `sandbox::sandbox::setup_project_mount`.
pub fn setup_project_mount(
    config: &runtime_config::SandboxConfig,
) -> anyhow::Result<Option<sandbox::ProjectMount>> {
    setup_project_mount_with(config, false)
}

/// [`setup_project_mount`]; `resume` resumes the named branch from its saved
/// ref (`sandbox::BranchStrategy::Resume`).
pub fn setup_project_mount_with(
    config: &runtime_config::SandboxConfig,
    resume: bool,
) -> anyhow::Result<Option<sandbox::ProjectMount>> {
    if config.project.is_none() {
        return Ok(None);
    }
    let mut rc_for_mount = config.clone();
    sandbox::project::setup_project_mount_with(&mut rc_for_mount, None, resume).map_err(|e| {
        let msg = match e {
            sandbox::Error::ProjectMount(msg) => msg,
            other => other.to_string(),
        };
        anyhow::anyhow!("Failed to create sandbox: {}", msg)
    })
}
