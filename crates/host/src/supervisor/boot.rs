//! Boot phases a supervisor records in `state.json` while `Starting`
//! ([`super::SupervisorState::boot`]), and the throttled recorder that
//! writes them.
//!
//! Phase ids, in boot order (stable; readers match on them):
//!
//! | id | what runs | recorded by |
//! |----|-----------|-------------|
//! | `admission` | host capacity check, supervisor start | the host, until the first `Starting` state (the supervisor checks admission before it writes any state, so a `Starting` state is never counted against itself) |
//! | `image` | image cache hit or layer pull (`cached`, `pulling <ref> <done>/<total> MB`) | supervisor (runtime SDK) |
//! | `rootfs` | root filesystem extraction / golden-rootfs clone | supervisor (runtime SDK) |
//! | `network` | VM configuration, mounts, gvproxy sidecar | supervisor (runtime SDK) |
//! | `vm` | VM subprocess spawn, kernel boot | supervisor (runtime SDK) |
//! | `guest` | waiting for the guest exec agent to answer | supervisor |

use std::time::{Duration, Instant};

use super::BootProgress;

pub const ADMISSION: &str = "admission";
pub const IMAGE: &str = "image";
pub const ROOTFS: &str = "rootfs";
pub const NETWORK: &str = "network";
pub const VM: &str = "vm";
pub const GUEST: &str = "guest";

/// Every phase id, in boot order.
pub const PHASES: [&str; 6] = [ADMISSION, IMAGE, ROOTFS, NETWORK, VM, GUEST];

/// The shared human label for a phase id (TUI and desktop).
pub fn phase_label(id: &str) -> Option<&'static str> {
    Some(match id {
        ADMISSION => "Checking resources",
        IMAGE => "Image",
        ROOTFS => "Root filesystem",
        NETWORK => "Network",
        VM => "Starting microVM",
        GUEST => "Guest boot",
        _ => return None,
    })
}

/// The shortest gap between two writes within one phase while bytes move
/// (at most 4 writes a second).
pub const MIN_WRITE_GAP: Duration = Duration::from_millis(250);

/// Turns boot events into `state.json` writes: a new phase is written at
/// once; a detail update within a phase that carries pull bytes is written
/// at most every [`MIN_WRITE_GAP`]; any other detail update at once. After
/// [`BootRecorder::finish`] nothing is written (a later restart of the same
/// sandbox must not flip a `Running` state back to `Starting`).
pub struct BootRecorder<W: FnMut(&BootProgress)> {
    write: W,
    stamp: Box<dyn Fn() -> String + Send>,
    current: Option<BootProgress>,
    last_write: Option<Instant>,
    finished: bool,
}

impl<W: FnMut(&BootProgress)> BootRecorder<W> {
    /// `write` persists a progress; `stamp` gives the wall time (rfc3339).
    pub fn new(write: W, stamp: Box<dyn Fn() -> String + Send>) -> Self {
        Self {
            write,
            stamp,
            current: None,
            last_write: None,
            finished: false,
        }
    }

    /// Record `phase` (with `detail` / pull `bytes`) at `now`.
    pub fn record(
        &mut self,
        phase: &str,
        detail: Option<String>,
        bytes: Option<(u64, u64)>,
        now: Instant,
    ) {
        if self.finished {
            return;
        }
        let same_phase = self.current.as_ref().is_some_and(|c| c.phase == phase);
        let next = BootProgress {
            phase: phase.to_string(),
            detail,
            phase_started_at: match (&self.current, same_phase) {
                (Some(c), true) => c.phase_started_at.clone(),
                _ => (self.stamp)(),
            },
            bytes_done: bytes.map(|b| b.0),
            bytes_total: bytes.map(|b| b.1),
        };
        if same_phase && self.current.as_ref() == Some(&next) {
            return;
        }
        let throttled = same_phase
            && bytes.is_some()
            && self
                .last_write
                .is_some_and(|t| now.saturating_duration_since(t) < MIN_WRITE_GAP);
        self.current = Some(next);
        if throttled {
            return;
        }
        if let Some(p) = &self.current {
            (self.write)(p);
        }
        self.last_write = Some(now);
    }

    /// The last recorded progress (written or throttled).
    pub fn current(&self) -> Option<&BootProgress> {
        self.current.as_ref()
    }

    /// Stop recording: the sandbox is `Running` or failed.
    pub fn finish(&mut self) {
        self.finished = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    type Log = Arc<Mutex<Vec<BootProgress>>>;

    fn recorder() -> (BootRecorder<impl FnMut(&BootProgress)>, Log) {
        let log: Log = Arc::default();
        let sink = Arc::clone(&log);
        let n = Arc::new(Mutex::new(0u32));
        let stamp = Box::new(move || {
            let mut n = n.lock().unwrap();
            *n += 1;
            format!("t{n}")
        });
        let rec = BootRecorder::new(
            move |p: &BootProgress| sink.lock().unwrap().push(p.clone()),
            stamp,
        );
        (rec, log)
    }

    #[test]
    fn phases_are_written_in_order_with_their_start_stamp() {
        let (mut rec, log) = recorder();
        let t0 = Instant::now();
        for (i, phase) in [IMAGE, ROOTFS, NETWORK, VM, GUEST].iter().enumerate() {
            rec.record(phase, None, None, t0 + Duration::from_millis(i as u64));
        }
        let log = log.lock().unwrap();
        let phases: Vec<_> = log.iter().map(|p| p.phase.as_str()).collect();
        assert_eq!(phases, [IMAGE, ROOTFS, NETWORK, VM, GUEST]);
        let stamps: Vec<_> = log.iter().map(|p| p.phase_started_at.as_str()).collect();
        assert_eq!(stamps, ["t1", "t2", "t3", "t4", "t5"]);
    }

    #[test]
    fn pull_updates_are_throttled_to_four_a_second() {
        let (mut rec, log) = recorder();
        let t0 = Instant::now();
        rec.record(IMAGE, None, None, t0);
        // 40 byte updates over one second (every 25 ms).
        for i in 1..=40u64 {
            let detail = format!("pulling x {i}/40 MB");
            rec.record(
                IMAGE,
                Some(detail),
                Some((i, 40)),
                t0 + Duration::from_millis(i * 25),
            );
        }
        let log = log.lock().unwrap();
        // The phase write, then at most one byte write per 250 ms.
        assert!(log.len() <= 1 + 4, "{} writes", log.len());
        assert!(log.len() >= 4, "{} writes", log.len());
        // The phase start stamp is kept across detail updates.
        assert!(log.iter().all(|p| p.phase_started_at == "t1"));
        // The latest (throttled) update is still known.
        assert_eq!(rec.current().unwrap().bytes_done, Some(40));
    }

    #[test]
    fn a_detail_without_bytes_and_a_new_phase_are_never_throttled() {
        let (mut rec, log) = recorder();
        let t0 = Instant::now();
        rec.record(IMAGE, None, None, t0);
        rec.record(
            IMAGE,
            Some("cached".into()),
            None,
            t0 + Duration::from_millis(1),
        );
        rec.record(ROOTFS, None, None, t0 + Duration::from_millis(2));
        let log = log.lock().unwrap();
        assert_eq!(log.len(), 3);
        assert_eq!(log[1].detail.as_deref(), Some("cached"));
        assert_eq!(log[2].phase, ROOTFS);
    }

    #[test]
    fn nothing_is_written_after_finish_or_when_unchanged() {
        let (mut rec, log) = recorder();
        let t0 = Instant::now();
        rec.record(VM, None, None, t0);
        rec.record(VM, None, None, t0 + Duration::from_secs(1));
        rec.finish();
        rec.record(NETWORK, None, None, t0 + Duration::from_secs(2));
        assert_eq!(log.lock().unwrap().len(), 1);
    }

    #[test]
    fn every_phase_has_a_label() {
        for p in PHASES {
            assert!(phase_label(p).is_some(), "{p}");
        }
        assert_eq!(phase_label("warp"), None);
    }
}
