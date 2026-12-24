//! Tests for `updater` (a fake manifest and installer; no network).

use super::*;
use std::cell::RefCell;
use std::path::PathBuf;

#[derive(Default)]
struct Fake {
    /// What `check` answers, in turn (the last one repeats).
    checks: RefCell<Vec<Result<Option<Found<u32>>, String>>>,
    download: Option<String>,
    install: Option<String>,
    installed: RefCell<Vec<(u32, Vec<u8>)>>,
    downloads: RefCell<u32>,
}

impl Fake {
    fn offering(version: &str) -> Self {
        Self {
            checks: RefCell::new(vec![Ok(Some(found(version)))]),
            ..Self::default()
        }
    }
}

fn found(version: &str) -> Found<u32> {
    Found {
        version: version.into(),
        notes: Some("notes".into()),
        pending: 7,
    }
}

impl Source for Fake {
    type Pending = u32;
    fn check(&self) -> Result<Option<Found<u32>>, String> {
        let mut c = self.checks.borrow_mut();
        if c.len() > 1 {
            c.remove(0)
        } else {
            c[0].clone()
        }
    }
    fn download(
        &self,
        _p: &u32,
        progress: &mut dyn FnMut(u64, Option<u64>),
    ) -> Result<Vec<u8>, String> {
        *self.downloads.borrow_mut() += 1;
        if let Some(e) = &self.download {
            return Err(e.clone());
        }
        let total = 3 * PROGRESS_STEP;
        for done in [
            1,
            PROGRESS_STEP / 2,
            PROGRESS_STEP,
            2 * PROGRESS_STEP,
            total,
        ] {
            progress(done, Some(total));
        }
        Ok(vec![1, 2, 3])
    }
    fn install(&self, p: &u32, bytes: &[u8]) -> Result<(), String> {
        if let Some(e) = &self.install {
            return Err(e.clone());
        }
        self.installed.borrow_mut().push((*p, bytes.to_vec()));
        Ok(())
    }
}

fn monitor(install: InstallKind) -> UpdateMonitor<u32> {
    UpdateMonitor::new("0.4.0", install, None, notice_command("linux", install))
}

fn phase(m: &UpdateMonitor<u32>) -> UpdatePhase {
    m.info(&UpdateSettings::default()).phase
}

/// Run a check, recording every phase emitted.
fn check_log(m: &UpdateMonitor<u32>, src: &Fake) -> Vec<UpdatePhase> {
    let log = RefCell::new(Vec::new());
    m.check(src, 1_000, &|| log.borrow_mut().push(phase(m)));
    log.into_inner()
}

#[test]
fn install_kind_follows_where_the_app_runs() {
    let yes = |_: &Path| true;
    let no = |_: &Path| false;
    let app = Path::new("/Applications/Nanosandbox.app/Contents/MacOS/nanosb-desktop");
    assert_eq!(install_kind("macos", app, None, &yes), InstallKind::InApp);
    assert_eq!(install_kind("macos", app, None, &no), InstallKind::Notice);
    let dev = Path::new("/src/target/debug/nanosb-desktop");
    assert_eq!(
        install_kind("macos", dev, None, &yes),
        InstallKind::Unsupported
    );

    let img = PathBuf::from("/home/u/.local/share/nanosandbox-desktop/Nanosandbox.AppImage");
    let mounted = Path::new("/tmp/.mount_Nano/usr/bin/nanosb-desktop");
    assert_eq!(
        install_kind("linux", mounted, Some(&img), &yes),
        InstallKind::InApp
    );
    assert_eq!(
        install_kind("linux", mounted, Some(&img), &no),
        InstallKind::Notice
    );
    let deb = Path::new("/usr/bin/nanosb-desktop");
    assert_eq!(install_kind("linux", deb, None, &yes), InstallKind::Notice);
    assert_eq!(
        install_kind("linux", dev, None, &yes),
        InstallKind::Unsupported
    );
    assert_eq!(
        install_kind("windows", dev, None, &yes),
        InstallKind::Unsupported
    );
}

#[test]
fn updates_are_off_without_a_key_or_an_installed_app() {
    assert!(off_reason("macos", None, InstallKind::InApp)
        .unwrap()
        .contains("update key"));
    assert!(off_reason("macos", Some("  "), InstallKind::InApp).is_some());
    assert!(off_reason("macos", Some("k"), InstallKind::Unsupported)
        .unwrap()
        .contains("not installed from a release"));
    assert_eq!(off_reason("macos", Some("k"), InstallKind::InApp), None);
    assert_eq!(off_reason("macos", Some("k"), InstallKind::Notice), None);
    // Windows: no update bundle yet, whatever the build or install.
    for install in [InstallKind::InApp, InstallKind::Unsupported] {
        assert_eq!(
            off_reason("windows", Some("k"), install).as_deref(),
            Some(WINDOWS_OFF)
        );
    }
    assert!(off_reason("linux", Some("k"), InstallKind::Unsupported)
        .unwrap()
        .contains("not installed from a release"));

    let m: UpdateMonitor<u32> = UpdateMonitor::new(
        "0.4.0",
        InstallKind::InApp,
        off_reason("macos", None, InstallKind::InApp),
        None,
    );
    let src = Fake::offering("0.5.0");
    assert!(!m.check(&src, 1, &|| {}));
    assert!(matches!(phase(&m), UpdatePhase::Off { .. }));
    assert_eq!(*src.downloads.borrow(), 0);
}

#[test]
fn a_check_is_due_at_launch_and_every_12_hours_when_on() {
    let h12 = CHECK_INTERVAL.as_millis() as u64;
    assert!(due(true, None, 5));
    assert!(!due(true, Some(1_000), 1_000 + h12 - 1));
    assert!(due(true, Some(1_000), 1_000 + h12));
    assert!(!due(false, None, 5));
}

#[test]
fn an_in_app_install_downloads_then_waits_for_restart() {
    let m = monitor(InstallKind::InApp);
    let src = Fake::offering("0.5.0");
    let log = check_log(&m, &src);
    assert_eq!(log[0], UpdatePhase::Checking);
    assert!(matches!(
        log[1],
        UpdatePhase::Downloading {
            done_bytes: 0,
            total_bytes: None,
            ..
        }
    ));
    // Progress in steps of 1 MiB and the last chunk, not every chunk.
    let sizes: Vec<u64> = log
        .iter()
        .filter_map(|p| match p {
            UpdatePhase::Downloading { done_bytes, .. } => Some(*done_bytes),
            _ => None,
        })
        .collect();
    assert_eq!(
        sizes,
        [0, PROGRESS_STEP, 2 * PROGRESS_STEP, 3 * PROGRESS_STEP]
    );
    assert_eq!(
        log.last().unwrap(),
        &UpdatePhase::Ready {
            version: "0.5.0".into(),
            notes: Some("notes".into())
        }
    );
    let info = m.info(&UpdateSettings::default());
    assert_eq!(info.last_checked_ms, Some(1_000));
    assert_eq!(info.command, None);
    // Nothing installed until asked.
    assert!(src.installed.borrow().is_empty());
    assert_eq!(m.install(&src, &|| {}), Ok(true));
    assert_eq!(*src.installed.borrow(), [(7, vec![1, 2, 3])]);
    // Installed once: nothing left to install.
    assert_eq!(m.install(&src, &|| {}), Ok(false));
}

#[test]
fn a_notice_install_only_says_a_version_exists() {
    let m = monitor(InstallKind::Notice);
    let src = Fake::offering("0.5.0");
    check_log(&m, &src);
    assert_eq!(
        phase(&m),
        UpdatePhase::Available {
            version: "0.5.0".into(),
            notes: Some("notes".into())
        }
    );
    assert_eq!(*src.downloads.borrow(), 0);
    assert_eq!(
        m.info(&UpdateSettings::default()).command.as_deref(),
        Some(DEB_COMMAND)
    );
    assert_eq!(m.install(&src, &|| {}), Ok(false));
}

#[test]
fn nothing_newer_is_up_to_date_and_a_failure_is_reported() {
    let m = monitor(InstallKind::InApp);
    let src = Fake {
        checks: RefCell::new(vec![Ok(None)]),
        ..Fake::default()
    };
    check_log(&m, &src);
    assert_eq!(phase(&m), UpdatePhase::UpToDate);

    let src = Fake {
        checks: RefCell::new(vec![Err("offline".into())]),
        ..Fake::default()
    };
    check_log(&m, &src);
    assert_eq!(
        phase(&m),
        UpdatePhase::Failed {
            message: "offline".into()
        }
    );

    let src = Fake {
        download: Some("signature mismatch".into()),
        ..Fake::offering("0.5.0")
    };
    check_log(&m, &src);
    assert_eq!(
        phase(&m),
        UpdatePhase::Failed {
            message: "Could not download 0.5.0: signature mismatch".into()
        }
    );
    assert_eq!(
        m.install(&src, &|| {}),
        Ok(false),
        "a failed download installs nothing"
    );
}

#[test]
fn a_downloaded_update_stays_ready_across_later_checks() {
    let m = monitor(InstallKind::InApp);
    let src = Fake {
        checks: RefCell::new(vec![
            Ok(Some(found("0.5.0"))),
            Err("offline".into()),
            Ok(None),
            Ok(Some(found("0.5.0"))),
        ]),
        ..Fake::default()
    };
    for _ in 0..4 {
        check_log(&m, &src);
        assert!(matches!(phase(&m), UpdatePhase::Ready { ref version, .. } if version == "0.5.0"));
    }
    assert_eq!(
        *src.downloads.borrow(),
        1,
        "the same version is not downloaded again"
    );
    // A newer one replaces it.
    let newer = Fake::offering("0.5.1");
    check_log(&m, &newer);
    assert!(matches!(phase(&m), UpdatePhase::Ready { ref version, .. } if version == "0.5.1"));
}

#[test]
fn a_failed_install_is_reported() {
    let m = monitor(InstallKind::InApp);
    let src = Fake {
        install: Some("read-only folder".into()),
        ..Fake::offering("0.5.0")
    };
    check_log(&m, &src);
    let err = m.install(&src, &|| {}).unwrap_err();
    assert_eq!(err, "Could not install the update: read-only folder");
    assert_eq!(phase(&m), UpdatePhase::Failed { message: err });
}

#[test]
fn notice_commands_name_the_platform_installer() {
    assert_eq!(
        notice_command("macos", InstallKind::Notice).as_deref(),
        Some(MACOS_COMMAND)
    );
    assert_eq!(
        notice_command("linux", InstallKind::Notice).as_deref(),
        Some(DEB_COMMAND)
    );
    assert_eq!(notice_command("linux", InstallKind::InApp), None);
}

#[test]
fn update_info_serializes_for_the_webview() {
    let m = monitor(InstallKind::InApp);
    let v = serde_json::to_value(m.info(&UpdateSettings::default())).unwrap();
    assert_eq!(v["phase"]["kind"], "idle");
    assert_eq!(v["install"], "in_app");
    assert_eq!(v["auto_check"], true);
    assert_eq!(v["install_on_quit"], false);
}
