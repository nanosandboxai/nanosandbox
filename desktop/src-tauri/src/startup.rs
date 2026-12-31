//! A new pane's start-up progress: the step list the pane shows while its
//! agent is created (`Pane.startup`), driven by the host's
//! [`CreateProgress`] (the supervisor's boot phases inside "Booting").
//!
//! Steps, in order: Cloning project (with a project) · Preparing sandbox ·
//! Checking resources · Image · Root filesystem · Network · Starting
//! microVM · Guest boot · Starting agent (interactive) · Attaching terminal.
//! A step the create skips (e.g. `image` for a non-OCI rootfs) is marked done
//! without a time.

use nanosb_host::agent::{CreateProgress, CreateStep};
use nanosb_host::supervisor::boot;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::store::ATTACH_STEP;

pub const CLONE: &str = "clone";
pub const PREPARE: &str = "prepare";
pub const AGENT: &str = "agent";
pub const ATTACH: &str = "attach";

/// A step's state in the list.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "lowercase")]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub enum StartupStepState {
    Pending,
    Active,
    Done,
    Failed,
}

/// One step of [`StartupProgress`], or of a start in an add-on's place.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct StartupStep {
    /// Stable id: `clone`, `prepare`, a boot phase id, `agent`, `attach`.
    pub id: String,
    pub label: String,
    pub state: StartupStepState,
    /// Epoch ms the step became active (the WebView ticks an active step's
    /// time from it).
    #[ts(type = "number | null")]
    pub started_ms: Option<u64>,
    /// How long a done or failed step took; null for a skipped step.
    #[ts(type = "number | null")]
    pub elapsed_ms: Option<u64>,
    /// The active step's detail (`cached`, `pulling <ref> 45/120 MB`, the
    /// project path).
    pub detail: Option<String>,
    /// Image pull bytes so far / in all, while layers download.
    #[ts(type = "number | null")]
    pub bytes_done: Option<u64>,
    #[ts(type = "number | null")]
    pub bytes_total: Option<u64>,
}

/// The step list a creating pane shows (kept on the pane when it fails).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct StartupProgress {
    pub steps: Vec<StartupStep>,
    /// The create stopped because the home it would get is in use: the pane asks
    /// how to go on.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub home_in_use: Option<crate::home_volume::HomeInUse>,
}

fn step(id: &str, label: &str) -> StartupStep {
    StartupStep {
        id: id.to_string(),
        label: label.to_string(),
        state: StartupStepState::Pending,
        started_ms: None,
        elapsed_ms: None,
        detail: None,
        bytes_done: None,
        bytes_total: None,
    }
}

impl StartupProgress {
    pub fn of(steps: Vec<StartupStep>) -> Self {
        Self {
            steps,
            home_in_use: None,
        }
    }

    /// The steps of a create (`cloning`: a project is set; `interactive`:
    /// the agent runs on an exec PTY), the first one active at `now_ms`.
    pub fn new(cloning: bool, interactive: bool, now_ms: u64) -> Self {
        let mut steps = Vec::new();
        if cloning {
            steps.push(step(CLONE, "Cloning project"));
        }
        steps.push(step(PREPARE, "Preparing sandbox"));
        for id in boot::PHASES {
            steps.push(step(id, boot::phase_label(id).unwrap_or(id)));
        }
        if interactive {
            steps.push(step(AGENT, "Starting agent"));
        }
        steps.push(step(ATTACH, ATTACH_STEP));
        let mut sp = Self::of(steps);
        let first = sp.steps[0].id.clone();
        sp.advance(&first, None, None, now_ms);
        sp
    }

    /// The steps of starting a stopped sandbox again (Start): the boot
    /// phases, Starting agent (`interactive`), Attaching terminal; the first
    /// one active at `now_ms`.
    pub fn for_start(interactive: bool, now_ms: u64) -> Self {
        let mut steps: Vec<StartupStep> = boot::PHASES
            .iter()
            .map(|id| step(id, boot::phase_label(id).unwrap_or(id)))
            .collect();
        if interactive {
            steps.push(step(AGENT, "Starting agent"));
        }
        steps.push(step(ATTACH, ATTACH_STEP));
        let mut sp = Self::of(steps);
        sp.advance(boot::ADMISSION, None, None, now_ms);
        sp
    }

    /// Apply a host progress report at `now_ms`.
    pub fn apply(&mut self, p: &CreateProgress, now_ms: u64) {
        let id = match p.step {
            CreateStep::Cloning => CLONE,
            CreateStep::Planning => PREPARE,
            CreateStep::Booting => p.phase.as_deref().unwrap_or(boot::ADMISSION),
            CreateStep::WaitingExec => AGENT,
        };
        self.advance(id, p.detail.clone(), p.bytes, now_ms);
    }

    /// Make step `id` the active one: earlier steps are done (a skipped one
    /// without a time), later ones stay pending. Re-applying the active step
    /// only updates its detail. An unknown id changes nothing.
    pub fn advance(
        &mut self,
        id: &str,
        detail: Option<String>,
        bytes: Option<(u64, u64)>,
        now_ms: u64,
    ) {
        let Some(at) = self.steps.iter().position(|s| s.id == id) else {
            return;
        };
        for s in &mut self.steps[..at] {
            match s.state {
                StartupStepState::Active => {
                    s.state = StartupStepState::Done;
                    s.elapsed_ms = s.started_ms.map(|t| now_ms.saturating_sub(t));
                    s.detail = finished_detail(s);
                    s.bytes_done = None;
                    s.bytes_total = None;
                }
                StartupStepState::Pending => s.state = StartupStepState::Done,
                StartupStepState::Done | StartupStepState::Failed => {}
            }
        }
        let s = &mut self.steps[at];
        if s.state != StartupStepState::Active {
            s.state = StartupStepState::Active;
            s.started_ms = Some(now_ms);
            s.elapsed_ms = None;
        }
        s.detail = detail;
        s.bytes_done = bytes.map(|b| b.0);
        s.bytes_total = bytes.map(|b| b.1);
    }

    /// Mark the active step failed at `now_ms` (the last started step when
    /// none is active).
    pub fn fail(&mut self, now_ms: u64) {
        let at = self
            .steps
            .iter()
            .rposition(|s| s.state == StartupStepState::Active)
            .or_else(|| {
                self.steps
                    .iter()
                    .rposition(|s| s.state != StartupStepState::Pending)
            });
        if let Some(s) = at.map(|i| &mut self.steps[i]) {
            s.state = StartupStepState::Failed;
            s.elapsed_ms = s.started_ms.map(|t| now_ms.saturating_sub(t));
            s.bytes_done = None;
            s.bytes_total = None;
        }
    }

    /// The active step's label (the pane's `Loading` step).
    pub fn active_label(&self) -> Option<&str> {
        self.steps
            .iter()
            .find(|s| s.state == StartupStepState::Active)
            .map(|s| s.label.as_str())
    }
}

/// What a finished step keeps of its detail: the image's outcome (`cached`,
/// `pulled … MB`); a byte counter mid-pull is dropped.
fn finished_detail(s: &StartupStep) -> Option<String> {
    match (&s.detail, s.id.as_str()) {
        (Some(d), boot::IMAGE) if !d.starts_with("pulling ") => Some(d.clone()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids_in(sp: &StartupProgress, state: StartupStepState) -> Vec<&str> {
        sp.steps
            .iter()
            .filter(|s| s.state == state)
            .map(|s| s.id.as_str())
            .collect()
    }

    fn labels(sp: &StartupProgress) -> Vec<&str> {
        sp.steps.iter().map(|s| s.label.as_str()).collect()
    }

    #[test]
    fn the_step_list_follows_the_brief() {
        let sp = StartupProgress::new(true, true, 0);
        assert_eq!(
            labels(&sp),
            [
                "Cloning project",
                "Preparing sandbox",
                "Checking resources",
                "Image",
                "Root filesystem",
                "Network",
                "Starting microVM",
                "Guest boot",
                "Starting agent",
                "Attaching terminal"
            ]
        );
        assert_eq!(sp.active_label(), Some("Cloning project"));
        // No project, headless: no clone step, no agent step.
        let sp = StartupProgress::new(false, false, 0);
        assert_eq!(labels(&sp)[0], "Preparing sandbox");
        assert!(!labels(&sp).contains(&"Starting agent"));
        assert_eq!(labels(&sp).last(), Some(&ATTACH_STEP));
    }

    #[test]
    fn host_progress_walks_the_steps_with_times() {
        let mut sp = StartupProgress::new(true, true, 1_000);
        sp.apply(
            &CreateProgress {
                detail: Some("/code/app".into()),
                ..CreateProgress::step(CreateStep::Cloning)
            },
            1_000,
        );
        assert_eq!(sp.steps[0].detail.as_deref(), Some("/code/app"));
        sp.apply(&CreateProgress::step(CreateStep::Planning), 1_400);
        sp.apply(&CreateProgress::booting("admission", None, None), 1_500);
        sp.apply(
            &CreateProgress::booting("image", Some("pulling a 1/4 MB".into()), Some((1, 4))),
            1_600,
        );
        let image = &sp.steps[3];
        assert_eq!(image.state, StartupStepState::Active);
        assert_eq!((image.bytes_done, image.bytes_total), (Some(1), Some(4)));
        assert_eq!(image.started_ms, Some(1_600));
        sp.apply(
            &CreateProgress::booting("image", Some("pulling a 3/4 MB".into()), Some((3, 4))),
            1_700,
        );
        assert_eq!(
            sp.steps[3].started_ms,
            Some(1_600),
            "same step keeps its start"
        );
        sp.apply(&CreateProgress::booting("rootfs", None, None), 2_600);
        assert_eq!(
            ids_in(&sp, StartupStepState::Done),
            [CLONE, PREPARE, "admission", "image"]
        );
        assert_eq!(sp.steps[0].elapsed_ms, Some(400));
        assert_eq!(sp.steps[0].detail, None, "a done step drops its detail");
        assert_eq!(sp.steps[3].elapsed_ms, Some(1_000));
        assert_eq!(sp.steps[3].bytes_done, None);
        assert_eq!(sp.active_label(), Some("Root filesystem"));
        assert_eq!(ids_in(&sp, StartupStepState::Pending).len(), 5);
    }

    #[test]
    fn a_cached_image_keeps_its_detail_and_skipped_steps_have_no_time() {
        let mut sp = StartupProgress::new(false, true, 0);
        sp.apply(
            &CreateProgress::booting("image", Some("cached".into()), None),
            10,
        );
        // The guest phase came straight after the image: rootfs..vm skipped.
        sp.apply(&CreateProgress::booting("guest", None, None), 50);
        let get = |id: &str| sp.steps.iter().find(|s| s.id == id).unwrap();
        assert_eq!(get("image").detail.as_deref(), Some("cached"));
        assert_eq!(get("image").elapsed_ms, Some(40));
        assert_eq!(get("network").state, StartupStepState::Done);
        assert_eq!(get("network").elapsed_ms, None);
        assert_eq!(get("admission").state, StartupStepState::Done);
    }

    #[test]
    fn a_start_has_the_boot_steps_only() {
        let sp = StartupProgress::for_start(true, 5);
        assert_eq!(
            labels(&sp),
            [
                "Checking resources",
                "Image",
                "Root filesystem",
                "Network",
                "Starting microVM",
                "Guest boot",
                "Starting agent",
                "Attaching terminal"
            ]
        );
        assert_eq!(sp.active_label(), Some("Checking resources"));
        assert_eq!(sp.steps[0].started_ms, Some(5));
        let headless = StartupProgress::for_start(false, 0);
        assert!(!labels(&headless).contains(&"Starting agent"));
    }

    #[test]
    fn attaching_finishes_every_step_and_a_failure_marks_the_active_one() {
        let mut sp = StartupProgress::new(false, true, 0);
        sp.apply(&CreateProgress::step(CreateStep::WaitingExec), 100);
        sp.advance(ATTACH, None, None, 200);
        assert_eq!(sp.active_label(), Some(ATTACH_STEP));
        assert!(ids_in(&sp, StartupStepState::Pending).is_empty());

        let mut sp = StartupProgress::new(false, true, 0);
        sp.apply(&CreateProgress::booting("vm", None, None), 100);
        sp.fail(350);
        let vm = sp.steps.iter().find(|s| s.id == "vm").unwrap();
        assert_eq!(vm.state, StartupStepState::Failed);
        assert_eq!(vm.elapsed_ms, Some(250));
        assert_eq!(sp.active_label(), None);
        assert_eq!(
            ids_in(&sp, StartupStepState::Pending),
            ["guest", AGENT, ATTACH]
        );
    }
}
