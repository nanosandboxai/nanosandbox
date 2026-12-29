//! Machine checks on a real Windows host. With `NANOSB_EXPECT_WHP=1` (a
//! machine with the HypervisorPlatform feature on, like the test VM) every
//! check must pass as the current, non-admin user.
#![cfg(windows)]

use nanosb_win_setup::{run, Options, Status, REQUIRED_DEPS};

#[test]
fn machine_checks_run_and_explain_failures() {
    let home = tempfile::tempdir().unwrap();
    let r = run(&Options {
        deps_dir: None,
        home: Some(home.path().to_path_buf()),
    });
    let ids: Vec<_> = r.checks.iter().map(|c| c.id).collect();
    assert_eq!(
        ids,
        [
            "windows_build",
            "arch",
            "firmware_virtualization",
            "hypervisor_platform",
            "whp_partition",
            "disk"
        ]
    );
    for c in &r.checks {
        eprintln!("{:?} {}: {}", c.status, c.id, c.detail);
        assert_eq!(c.status == Status::Pass, c.fix.is_none(), "{c:?}");
    }
    if std::env::var_os("NANOSB_EXPECT_WHP").is_some() {
        assert!(
            r.checks.iter().all(|c| c.status == Status::Pass),
            "expected every check to pass: {:#?}",
            r.checks
        );
    }
}

#[test]
fn deps_dir_from_env_passes() {
    let Some(d) = std::env::var_os("NANOSB_DEPS_DIR") else {
        eprintln!("SKIP: NANOSB_DEPS_DIR not set");
        return;
    };
    let c = nanosb_win_setup::check_deps(std::path::Path::new(&d));
    assert_eq!(c.status, Status::Pass, "{c:?} (need {REQUIRED_DEPS:?})");
}
