//! The startup screen's model: the five steps the runtime supervisor runs
//! at launch ([`crate::runtime_sup::RuntimeMonitor::check`]) and how far
//! each got, sent to the WebView as `app://startup` ([`STARTUP_EVENT`]) and
//! read with `startup_get`.
//!
//! Steps, in order ([`STEPS`]):
//!
//! 1. `host` — Check this computer: OS, architecture and virtualization
//!    (Hypervisor.framework / `/dev/kvm`), from `nanosb_host::doctor`.
//! 2. `install` — Install the runtime: copy the bundled runtime into
//!    `$NANOSB_HOME/desktop/runtime/<version>` (bytes copied as progress).
//! 3. `files` — Check runtime files: firmware, network helper, guest agent
//!    and the helper's signature (`nanosb_host::doctor` plus the app's
//!    re-sign).
//! 4. `start` — Start the runtime: a helper answers on `desktop/helper.sock`.
//! 5. `data` — Check your data: what the CLI installation shares, the
//!    sandboxes and images there. A sharing problem is a warning.
//!
//! A failed step stops the run: the steps after it are `Skipped` ("Waiting
//! for the step above") and the phase is [`LaunchPhase::Failed`]. The screen
//! shows at once for an install ([`LaunchReason::FirstLaunch`] /
//! [`LaunchReason::Update`]) or a failure ([`LaunchChecks::shows_at_once`]);
//! otherwise the WebView shows it only when the run is not over about a
//! second after launch.

use serde::Serialize;
use ts_rs::TS;

/// Event name carrying a [`LaunchChecks`] whenever it changes.
pub const STARTUP_EVENT: &str = "app://startup";

pub const HOST: &str = "host";
pub const INSTALL: &str = "install";
pub const FILES: &str = "files";
pub const START: &str = "start";
pub const DATA: &str = "data";

/// The steps' ids and labels, in order.
pub const STEPS: [(&str, &str); 5] = [
    (HOST, "Check this computer"),
    (INSTALL, "Install the runtime"),
    (FILES, "Check runtime files"),
    (START, "Start the runtime"),
    (DATA, "Check your data"),
];

/// A later step's detail while an earlier one failed.
pub const WAITING: &str = "Waiting for the step above";

/// A step's state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "lowercase")]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub enum LaunchStepStatus {
    Pending,
    Running,
    Done,
    /// Done, with something to know (no `gvproxy`, an older CLI).
    Warning,
    Failed,
    /// Not run because an earlier step failed.
    Skipped,
}

/// Bytes copied so far by the install step.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct LaunchProgress {
    #[ts(type = "number")]
    pub done_bytes: u64,
    #[ts(type = "number")]
    pub total_bytes: u64,
}

/// One step of [`LaunchChecks`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct LaunchStep {
    /// [`HOST`], [`INSTALL`], [`FILES`], [`START`] or [`DATA`].
    pub id: String,
    pub label: String,
    pub status: LaunchStepStatus,
    /// One line: what it does now, found, or why it failed.
    pub detail: String,
    /// What to do, in plain words (a failed or warning step).
    pub fix: Option<String>,
    /// The exact command that fixes it (`sudo usermod -aG kvm $USER`).
    pub command: Option<String>,
    /// Repair installation fixes it (the runtime files are broken).
    pub repair: bool,
    /// The install's bytes while it copies.
    pub progress: Option<LaunchProgress>,
}

/// Why the screen is due.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub enum LaunchReason {
    /// No runtime folder of any version yet: the first launch.
    FirstLaunch,
    /// This version's folder is new, an older one exists: an app update.
    Update,
    /// This version is installed: a normal launch.
    Launch,
}

/// Where the run is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "lowercase")]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub enum LaunchPhase {
    Running,
    Ready,
    Failed,
}

/// The startup screen's state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct LaunchChecks {
    pub reason: LaunchReason,
    pub phase: LaunchPhase,
    /// The app's runtime version (`0.4.0`).
    pub version: String,
    /// The newest other runtime version folder (an update's "from").
    pub previous_version: Option<String>,
    /// Sandboxes running at launch (they keep running through an update).
    pub running_sandboxes: u32,
    /// "macOS 15.2 · arm64", once step 1 ran.
    pub platform: Option<String>,
    pub steps: Vec<LaunchStep>,
    /// What was done, one line each ("0.4 s  Copied 92 MB to …").
    pub log: Vec<String>,
    /// This build carries a bundled runtime (Repair installation works).
    pub can_repair: bool,
    /// When the current run began.
    #[serde(skip)]
    #[ts(skip)]
    began: Option<std::time::Instant>,
}

/// Megabytes, rounded up ("92 MB").
pub fn mb(bytes: u64) -> String {
    format!("{} MB", bytes.div_ceil(1024 * 1024))
}

impl LaunchChecks {
    /// Every step pending; a normal launch until [`LaunchChecks::set_reason`].
    pub fn new(version: &str, can_repair: bool) -> Self {
        Self {
            reason: LaunchReason::Launch,
            phase: LaunchPhase::Running,
            version: version.to_string(),
            previous_version: None,
            running_sandboxes: 0,
            platform: None,
            steps: STEPS
                .iter()
                .map(|(id, label)| LaunchStep {
                    id: (*id).to_string(),
                    label: (*label).to_string(),
                    status: LaunchStepStatus::Pending,
                    detail: String::new(),
                    fix: None,
                    command: None,
                    repair: false,
                    progress: None,
                })
                .collect(),
            log: Vec::new(),
            can_repair,
            began: None,
        }
    }

    pub fn set_reason(&mut self, reason: LaunchReason, previous: Option<String>, running: u32) {
        self.reason = reason;
        self.previous_version = previous;
        self.running_sandboxes = running;
    }

    /// Whether the screen shows without waiting: an install, or a failure.
    pub fn shows_at_once(&self) -> bool {
        self.reason != LaunchReason::Launch || self.phase == LaunchPhase::Failed
    }

    /// A new run: every step pending again (the log is kept).
    pub fn begin(&mut self) {
        if !self.log.is_empty() {
            self.log.push("Checking again".into());
        }
        self.began = Some(std::time::Instant::now());
        self.phase = LaunchPhase::Running;
        for s in &mut self.steps {
            s.status = LaunchStepStatus::Pending;
            s.detail.clear();
            s.fix = None;
            s.command = None;
            s.repair = false;
            s.progress = None;
        }
    }

    pub fn step(&self, id: &str) -> Option<&LaunchStep> {
        self.steps.iter().find(|s| s.id == id)
    }

    fn step_mut(&mut self, id: &str) -> Option<&mut LaunchStep> {
        self.steps.iter_mut().find(|s| s.id == id)
    }

    /// A line for Show details, with the time since the run began.
    pub fn note(&mut self, line: impl AsRef<str>) {
        let t = self.began.map(|b| b.elapsed().as_secs_f64()).unwrap_or(0.0);
        self.log.push(format!("{t:>5.1} s  {}", line.as_ref()));
    }

    /// `id` is running, doing `detail`.
    pub fn run(&mut self, id: &str, detail: impl Into<String>) {
        if let Some(s) = self.step_mut(id) {
            s.status = LaunchStepStatus::Running;
            s.detail = detail.into();
        }
    }

    /// The install copied `done` of `total` bytes.
    pub fn progress(&mut self, id: &str, done: u64, total: u64) {
        if let Some(s) = self.step_mut(id) {
            s.progress = Some(LaunchProgress {
                done_bytes: done,
                total_bytes: total,
            });
            s.detail = format!("Copying files · {} of {}", mb(done), mb(total));
        }
    }

    /// `id` finished (`Done` or `Warning`) with `detail`.
    pub fn finish(&mut self, id: &str, status: LaunchStepStatus, detail: impl Into<String>) {
        let detail = detail.into();
        let label = self.step(id).map(|s| s.label.clone()).unwrap_or_default();
        if let Some(s) = self.step_mut(id) {
            s.status = status;
            s.detail = detail.clone();
            s.progress = None;
        }
        self.note(format!("{label}: {detail}"));
    }

    /// A warning's fix (an older CLI: run the install script again).
    pub fn advise(&mut self, id: &str, fix: Option<String>, command: Option<String>) {
        if let Some(s) = self.step_mut(id) {
            s.fix = fix;
            s.command = command;
        }
    }

    /// `id` failed: the steps after it are skipped and the run is over.
    pub fn fail(
        &mut self,
        id: &str,
        reason: impl Into<String>,
        fix: Option<String>,
        command: Option<String>,
        repair: bool,
    ) {
        let reason = reason.into();
        let label = self.step(id).map(|s| s.label.clone()).unwrap_or_default();
        let mut after = false;
        for s in &mut self.steps {
            if after {
                s.status = LaunchStepStatus::Skipped;
                s.detail = WAITING.into();
                s.progress = None;
            } else if s.id == id {
                s.status = LaunchStepStatus::Failed;
                s.detail = reason.clone();
                s.fix = fix.clone();
                s.command = command.clone();
                s.repair = repair;
                s.progress = None;
                after = true;
            }
        }
        self.phase = LaunchPhase::Failed;
        self.note(format!("{label} failed: {reason}"));
    }

    /// Every step passed.
    pub fn ready(&mut self) {
        if self.phase != LaunchPhase::Failed {
            self.phase = LaunchPhase::Ready;
            self.note("Ready");
        }
    }

    /// The same outcome as `other` (statuses, details, phase), ignoring the
    /// log: a background re-run that changed nothing is not sent again.
    pub fn same_outcome(&self, other: &Self) -> bool {
        self.phase == other.phase
            && self.steps.len() == other.steps.len()
            && self
                .steps
                .iter()
                .zip(&other.steps)
                .all(|(a, b)| a.status == b.status && a.detail == b.detail)
    }
}

/// Step 1's detail from the platform label and the host checks: "macOS 15.2
/// · arm64 · Hypervisor.framework available" / "Linux 6.8 · x86_64 ·
/// /dev/kvm ready".
pub fn host_detail(platform: &str, checks: &[nanosb_host::doctor::Check]) -> String {
    let virt = checks.iter().find_map(|c| match c.id.as_str() {
        "hypervisor" => Some("Hypervisor.framework available"),
        "kvm" => Some("/dev/kvm ready"),
        _ => None,
    });
    match virt {
        Some(v) => format!("{platform} · {v}"),
        None => platform.to_string(),
    }
}

/// "1 sandbox" / "3 sandboxes".
fn count(n: usize, one: &str, many: &str) -> String {
    if n == 1 {
        format!("1 {one}")
    } else {
        format!("{n} {many}")
    }
}

/// What step 5 found under `nanosb_home`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DataFacts {
    pub sandboxes: usize,
    pub images: usize,
    /// The CLI installation's version (`$NANOSB_HOME/bin/nanosb --version`).
    pub cli_version: Option<String>,
    /// There is a CLI installation (its version may be unknown).
    pub cli_installed: bool,
}

/// Sandboxes (folders under `sandboxes/`) and cached images (manifests
/// under `images/manifests/<registry>/<repo>/<tag>`).
pub fn data_counts(nanosb_home: &std::path::Path) -> (usize, usize) {
    let dirs = |p: std::path::PathBuf| -> Vec<std::path::PathBuf> {
        std::fs::read_dir(p)
            .map(|e| e.flatten().map(|e| e.path()).collect())
            .unwrap_or_default()
    };
    let sandboxes = dirs(nanosb_home.join("sandboxes"))
        .into_iter()
        .filter(|p| p.is_dir())
        .count();
    let images = dirs(nanosb_home.join("images/manifests"))
        .into_iter()
        .filter(|p| p.is_dir())
        .flat_map(dirs)
        .filter(|p| p.is_dir())
        .flat_map(dirs)
        .filter(|p| p.is_file())
        .count();
    (sandboxes, images)
}

/// Step 5's outcome: status, detail and (for a warning) the fix.
pub fn data_outcome(facts: &DataFacts, version: &str) -> (LaunchStepStatus, String) {
    let mut detail = format!(
        "{} · {}",
        count(facts.sandboxes, "sandbox", "sandboxes"),
        count(facts.images, "image", "images")
    );
    let warnings =
        nanosb_host::installations::sharing_warnings(facts.cli_version.as_deref(), Some(version));
    if let Some(w) = warnings.first() {
        return (LaunchStepStatus::Warning, w.clone());
    }
    match (&facts.cli_version, facts.cli_installed) {
        (Some(v), _) => detail.push_str(&format!(" · shared with the nanosb command {v}")),
        (None, true) => detail.push_str(" · shared with the nanosb command"),
        (None, false) => {}
    }
    (LaunchStepStatus::Done, detail)
}

#[cfg(test)]
#[path = "launch_tests.rs"]
mod tests;
