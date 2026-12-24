//! The checks of the `nanosb` command (`nanosb doctor` and the TUI's
//! pre-launch check), as [`nanosb_host::doctor::Check`]s: one list, so both
//! say the same thing about the same computer, and the desktop app's
//! startup screen runs the same host and runtime-file checks.
//!
//! macOS and Linux: [`nanosb_host::doctor::cli_checks`] (the platform and
//! its virtualization, the runtime files where the runtime looks for them,
//! this program's entitlement). Windows: the runtime's prerequisite checks
//! (`nanosb-win-setup`'s machine checks, the WHP support files, the guest
//! init and free disk space), each with its own fix
//! ([`checks_from_validation`]).

use nanosb_host::doctor::{Check, Status};

/// Every check the `nanosb` command runs before it starts sandboxes.
#[cfg(unix)]
pub async fn cli_checks() -> Vec<Check> {
    use nanosb_host::doctor::{RealProbe, Search};
    let exe = std::env::current_exe().ok();
    nanosb_host::doctor::cli_checks(
        &nanosb_host::supervisor::nanosb_home(),
        &Search::from_env(),
        &RealProbe,
        exe.as_deref(),
    )
}

/// Every check the `nanosb` command runs before it starts sandboxes.
#[cfg(windows)]
pub async fn cli_checks() -> Vec<Check> {
    checks_from_validation(&sandbox::validation::validate_runtime_prerequisites_detailed().await)
}

/// The runtime's per-check outcomes as doctor checks (Windows reports every
/// check, passed ones included), then each error that has no named check of
/// its own, as a failed check. Warnings without a named check are not
/// mapped (on Windows every warning comes from a named check).
pub fn checks_from_validation(v: &sandbox::validation::ValidationResult) -> Vec<Check> {
    use sandbox::validation::CheckStatus;
    let mut out: Vec<Check> = v
        .checks
        .iter()
        .map(|c| Check {
            id: c.id.clone(),
            name: c.name.clone(),
            status: match c.status {
                CheckStatus::Pass => Status::Ok,
                CheckStatus::Warn => Status::Warn,
                CheckStatus::Fail => Status::Fail,
            },
            message: c.detail.clone(),
            fix: c.fix.clone(),
            command: None,
        })
        .collect();
    for e in &v.errors {
        if !v.checks.iter().any(|c| c.name == e.check) {
            out.push(Check {
                id: e.check.to_lowercase().replace(' ', "_"),
                name: e.check.clone(),
                status: Status::Fail,
                message: e.message.clone(),
                fix: e.fix_hint.clone(),
                command: None,
            });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use sandbox::validation::{CheckStatus, ValidationResult};

    #[test]
    fn every_runtime_check_becomes_a_doctor_check() {
        let mut v = ValidationResult::default();
        v.push_check(
            "hypervisor_platform",
            "Windows Hypervisor Platform",
            CheckStatus::Fail,
            "not enabled",
            Some("Turn it on, then restart Windows.".into()),
        );
        v.push_check("arch", "Architecture", CheckStatus::Pass, "x64", None);
        v.push_check("disk", "Free disk space", CheckStatus::Warn, "2 GB", None);
        v.add_error("Platform", "Platform not supported", None);
        let checks = checks_from_validation(&v);
        let got: Vec<(&str, Status)> = checks.iter().map(|c| (c.id.as_str(), c.status)).collect();
        assert_eq!(
            got,
            vec![
                ("hypervisor_platform", Status::Fail),
                ("arch", Status::Ok),
                ("disk", Status::Warn),
                ("platform", Status::Fail),
            ]
        );
        assert_eq!(
            checks[0].fix.as_deref(),
            Some("Turn it on, then restart Windows.")
        );
        assert!(!nanosb_host::doctor::passed(&checks));
    }
}
