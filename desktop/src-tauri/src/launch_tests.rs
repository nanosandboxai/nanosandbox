//! Tests for `launch` (the startup screen's model; temp dirs only).

use super::*;

fn statuses(c: &LaunchChecks) -> Vec<LaunchStepStatus> {
    c.steps.iter().map(|s| s.status).collect()
}

#[test]
fn a_new_model_lists_the_five_steps_pending() {
    let c = LaunchChecks::new("0.4.0", true);
    let ids: Vec<_> = c.steps.iter().map(|s| s.id.as_str()).collect();
    assert_eq!(ids, [HOST, INSTALL, FILES, START, DATA]);
    assert_eq!(c.steps[0].label, "Check this computer");
    assert!(statuses(&c).iter().all(|s| *s == LaunchStepStatus::Pending));
    assert_eq!(c.phase, LaunchPhase::Running);
    assert!(!c.shows_at_once(), "a normal launch waits a second first");
}

#[test]
fn an_install_shows_at_once() {
    let mut c = LaunchChecks::new("0.4.0", true);
    c.set_reason(LaunchReason::FirstLaunch, None, 0);
    assert!(c.shows_at_once());
    c.set_reason(LaunchReason::Update, Some("0.3.2".into()), 2);
    assert!(c.shows_at_once());
    assert_eq!(c.previous_version.as_deref(), Some("0.3.2"));
    assert_eq!(c.running_sandboxes, 2);
}

#[test]
fn a_failed_step_skips_the_later_ones_and_shows_at_once() {
    let mut c = LaunchChecks::new("0.4.0", true);
    c.begin();
    c.finish(HOST, LaunchStepStatus::Done, "macOS 15.2 · arm64");
    c.run(INSTALL, "Copying files…");
    c.progress(INSTALL, 10 * 1024 * 1024, 92 * 1024 * 1024);
    assert_eq!(c.steps[1].detail, "Copying files · 10 MB of 92 MB");
    assert_eq!(
        c.steps[1].progress,
        Some(LaunchProgress {
            done_bytes: 10 * 1024 * 1024,
            total_bytes: 92 * 1024 * 1024
        })
    );
    c.finish(INSTALL, LaunchStepStatus::Done, "Copied 92 MB");
    assert_eq!(c.steps[1].progress, None, "done: no bar");
    c.fail(
        FILES,
        "The runtime files are incomplete: exec-agent is missing.",
        Some("Repair the installation.".into()),
        None,
        true,
    );
    assert_eq!(
        statuses(&c),
        [
            LaunchStepStatus::Done,
            LaunchStepStatus::Done,
            LaunchStepStatus::Failed,
            LaunchStepStatus::Skipped,
            LaunchStepStatus::Skipped
        ]
    );
    assert!(c.steps[2].repair);
    assert_eq!(c.steps[3].detail, WAITING);
    assert_eq!(c.phase, LaunchPhase::Failed);
    assert!(c.shows_at_once());
    c.ready();
    assert_eq!(c.phase, LaunchPhase::Failed, "ready never hides a failure");
    assert!(c
        .log
        .iter()
        .any(|l| l.contains("Check runtime files failed")));
}

#[test]
fn begin_resets_the_steps_and_keeps_the_log() {
    let mut c = LaunchChecks::new("0.4.0", true);
    c.begin();
    c.fail(
        HOST,
        "no kvm",
        None,
        Some("sudo usermod -aG kvm $USER".into()),
        false,
    );
    let lines = c.log.len();
    c.begin();
    assert!(statuses(&c).iter().all(|s| *s == LaunchStepStatus::Pending));
    assert_eq!(c.steps[0].command, None);
    assert_eq!(c.phase, LaunchPhase::Running);
    assert_eq!(c.log.len(), lines + 1);
    assert_eq!(c.log.last().unwrap(), "Checking again");
}

#[test]
fn same_outcome_ignores_the_log() {
    let mut a = LaunchChecks::new("0.4.0", true);
    a.begin();
    a.fail(HOST, "no kvm", None, None, false);
    let mut b = a.clone();
    b.note("something");
    assert!(a.same_outcome(&b));
    b.begin();
    assert!(!a.same_outcome(&b));
}

#[test]
fn host_detail_names_the_virtualization() {
    use nanosb_host::doctor::{host_checks, Kvm, Probe};
    struct Mac;
    impl Probe for Mac {
        fn os(&self) -> String {
            "macos".into()
        }
        fn arch(&self) -> String {
            "aarch64".into()
        }
        fn os_version(&self) -> Option<String> {
            Some("15.2".into())
        }
        fn hv_support(&self) -> Option<bool> {
            Some(true)
        }
        fn kvm(&self) -> Kvm {
            Kvm::NotNeeded
        }
        fn hypervisor_entitlement(&self, _: &std::path::Path) -> Option<bool> {
            None
        }
    }
    assert_eq!(
        host_detail("macOS 15.2 · arm64", &host_checks(&Mac)),
        "macOS 15.2 · arm64 · Hypervisor.framework available"
    );
}

#[test]
fn data_counts_sandboxes_and_image_manifests() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path();
    for s in ["a", "b"] {
        std::fs::create_dir_all(home.join("sandboxes").join(s)).unwrap();
    }
    let repo = home.join("images/manifests/docker.io/library_node");
    std::fs::create_dir_all(&repo).unwrap();
    std::fs::write(repo.join("22"), "{}").unwrap();
    std::fs::write(repo.join("20"), "{}").unwrap();
    assert_eq!(data_counts(home), (2, 2));
    assert_eq!(data_counts(&home.join("none")), (0, 0));
}

#[test]
fn data_outcome_warns_when_the_cli_is_too_old_to_share() {
    let facts = DataFacts {
        sandboxes: 1,
        images: 3,
        cli_version: Some("0.4.0".into()),
        cli_installed: true,
    };
    assert_eq!(
        data_outcome(&facts, "0.4.0"),
        (
            LaunchStepStatus::Done,
            "1 sandbox · 3 images · shared with the nanosb command 0.4.0".into()
        )
    );
    let old = DataFacts {
        cli_version: Some("0.3.0".into()),
        ..facts.clone()
    };
    let (st, detail) = data_outcome(&old, "0.4.0");
    assert_eq!(st, LaunchStepStatus::Warning);
    assert!(
        detail.starts_with("The nanosb command (0.3.0) is older"),
        "{detail}"
    );
    let none = DataFacts {
        cli_version: None,
        cli_installed: false,
        sandboxes: 0,
        images: 0,
    };
    assert_eq!(data_outcome(&none, "0.4.0").1, "0 sandboxes · 0 images");
}
