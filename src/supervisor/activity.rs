//! Records what a sandbox does, as seen from the host.
//!
//! Sources: the workload's command and exit, its console output, and its network
//! traffic (from libkrun's frame tap). Nothing here may slow or stop a sandbox:
//! queues are bounded, full queues drop and count, and a failure to record is
//! logged and reported as missing coverage.
//!
//! Not visible from here: processes the workload starts inside the VM, and its
//! file access. Both are reported as `coverage.missing`.

#[cfg(unix)]
use nanosb_monitor::net::FlowTracker;
use nanosb_monitor::{
    kind, ActivityWriter, Detector, MonitorPolicy, PatternScope, Profile, PtyLogWriter, RawEvent,
    Recorder, RecorderHandle, RecorderOptions, Redactor, Source, WriterOptions,
    DEFAULT_PTY_SESSION_BYTES,
};
use runtime::config::{FrontDoor, MonitorSource, SandboxConfig};
use std::net::Ipv4Addr;
use std::path::{Path, PathBuf};
#[cfg(unix)]
use std::sync::atomic::AtomicBool;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{sync_channel, RecvTimeoutError, SyncSender};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
#[cfg(unix)]
use tracing::info;
use tracing::warn;

/// Set by `nanosb supervise`: the spec came from the node agent or the shim.
pub const FRONT_DOOR_ENV: &str = "NANOSB_FRONT_DOOR";
const CONSOLE_QUEUE: usize = 256;
/// Stored lines waiting for the live detector.
const DETECT_QUEUE: usize = 8192;
/// Recent events kept so a finding can carry copies of its evidence.
const EVIDENCE_RING: usize = 4096;
/// Findings stored per rule; later ones are counted, so a guest repeating one
/// trigger cannot flood the never-rotated `critical.jsonl`.
const FINDINGS_PER_RULE: u64 = 50;
const TICK: Duration = Duration::from_secs(1);

pub struct Capture {
    recorder: Recorder,
    handle: RecorderHandle,
    console: Option<(ConsoleTap, JoinHandle<()>)>,
    net: Option<NetCollector>,
    /// Guest kernel sensor (eBPF sensor relay), when the `proc` layer is on.
    #[cfg(unix)]
    proc: Option<ProcCollector>,
    /// Virtiofs file activity from the VMM (design §6.5).
    #[cfg(unix)]
    fs: Option<FsCollector>,
    /// Activity directory, and whether terminal output is recorded there.
    dir: PathBuf,
    /// Layers that were on: `pty` records terminal output, `exec` records
    /// `exec.*` events (also the workload's own request and exit).
    #[cfg_attr(not(unix), allow(dead_code))]
    pty: bool,
    exec_layer: bool,
    #[cfg(unix)]
    exec: Option<(super::exec_tap::ExecTap, JoinHandle<()>)>,
    /// Live detection over the stored events (design §9).
    detect: Option<JoinHandle<()>>,
}

/// Feeds console bytes to the recorder without ever waiting for it.
#[derive(Clone)]
pub struct ConsoleTap {
    tx: SyncSender<(usize, Vec<u8>)>,
    dropped: Arc<AtomicU64>,
}

impl ConsoleTap {
    /// `stream`: 0 = stdout, 1 = stderr.
    pub fn push(&self, stream: usize, data: &[u8]) {
        if self.tx.try_send((stream, data.to_vec())).is_err() {
            self.dropped.fetch_add(data.len() as u64, Ordering::Relaxed);
        }
    }
}

/// Why [`Capture::start_with_policy`] could not start.
#[derive(Debug)]
pub enum StartError {
    /// A layer the sandbox turned on (or left on by default) cannot run.
    LayerUnavailable {
        layer: MonitorSource,
        reason: String,
    },
    Other(anyhow::Error),
}

impl std::fmt::Display for StartError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            StartError::LayerUnavailable { layer, reason } => {
                let l = source_name(layer);
                write!(
                    f,
                    "monitoring layer '{l}' is on but cannot run: {reason}; \
                     turn it off with monitor.layers.{l}: false"
                )
            }
            StartError::Other(e) => write!(f, "{e:#}"),
        }
    }
}

impl std::error::Error for StartError {}

impl From<anyhow::Error> for StartError {
    fn from(e: anyhow::Error) -> Self {
        StartError::Other(e)
    }
}

impl From<std::io::Error> for StartError {
    fn from(e: std::io::Error) -> Self {
        StartError::Other(e.into())
    }
}

fn unavailable(layer: MonitorSource, reason: impl Into<String>) -> StartError {
    StartError::LayerUnavailable {
        layer,
        reason: reason.into(),
    }
}

fn source_name(s: &MonitorSource) -> String {
    match s {
        MonitorSource::Net => "net",
        MonitorSource::Fs => "fs",
        MonitorSource::Proc => "proc",
        MonitorSource::Exec => "exec",
        MonitorSource::Pty => "pty",
        MonitorSource::Console => "console",
    }
    .to_owned()
}

/// `$NANOSB_MONITOR_POLICY`, else `<NANOSB_HOME>/monitor/policy.yml`.
fn policy_path() -> PathBuf {
    MonitorPolicy::path(&nanosb_host::supervisor::nanosb_home().join("monitor"))
}

fn front_door() -> FrontDoor {
    match std::env::var(FRONT_DOOR_ENV).as_deref() {
        Ok("supervised") => FrontDoor::Supervised,
        _ => FrontDoor::Local,
    }
}

fn front_door_name() -> &'static str {
    match front_door() {
        FrontDoor::Local => "local",
        FrontDoor::Supervised => "supervised",
    }
}

/// Agent kind from the OCI image: the repository's last path segment, minus any
/// tag or digest. `ghcr.io/nanosandboxai/nanosandbox/opencode:latest` -> `opencode`.
pub fn agent_type(image: &str) -> &str {
    let no_digest = image.split('@').next().unwrap_or(image);
    let repo = no_digest.rsplit('/').next().unwrap_or(no_digest);
    let name = repo.split(':').next().unwrap_or(repo);
    if name.is_empty() {
        "unknown"
    } else {
        name
    }
}

impl Capture {
    /// Call before the VM boots. `Ok(None)` when monitoring is turned off.
    pub fn start(sandbox_dir: &Path, config: &SandboxConfig) -> Result<Option<Self>, StartError> {
        Self::start_with_policy(sandbox_dir, config, &policy_path())
    }

    /// As [`Capture::start`], with an explicit policy file location.
    pub fn start_with_policy(
        sandbox_dir: &Path,
        config: &SandboxConfig,
        policy_file: &Path,
    ) -> Result<Option<Self>, StartError> {
        // A policy that cannot be read or trusted is an error: ignoring it
        // would silently drop its redaction patterns.
        let policy = MonitorPolicy::load(policy_file).map_err(|e| anyhow::anyhow!("{e}"))?;
        let mut resolved = config.clone();
        if let Some(p) = &policy {
            let mut m = resolved.monitor.take().unwrap_or_default();
            p.apply_defaults(&mut m);
            resolved.monitor = Some(m);
            let deprecated = p.deprecated_fields();
            if !deprecated.is_empty() {
                warn!(
                    fields = ?deprecated,
                    "monitor policy floor fields are deprecated and ignored (a policy only sets defaults)"
                );
            }
        }
        let monitor = resolved.monitor_effective(front_door());
        let door = front_door();
        let layers = resolved
            .monitor
            .as_ref()
            .map(|m| m.layers)
            .unwrap_or_default();
        let on = |s: MonitorSource| layers.is_on(s, door);
        if !monitor.require.is_empty() {
            warn!(
                sandbox = %config.name,
                "monitor.require is deprecated and ignored: turn layers on or off with monitor.layers"
            );
        }
        if !monitor.enabled {
            warn!(
                sandbox = %config.name,
                "activity monitoring is turned off for this sandbox: the run is unmonitored"
            );
            return Ok(None);
        }
        // Checked before anything is created: a layer that is on but cannot
        // run refuses the start (there is no fallback).
        if on(MonitorSource::Proc) {
            if let Some(reason) = kernel_sensor_unavailable() {
                return Err(unavailable(MonitorSource::Proc, reason));
            }
        }
        let redactor = seeded_redactor(sandbox_dir, config);
        redactor
            .set_extra_patterns(PatternScope::SpecPty, &monitor.redact_extra_patterns)
            .map_err(|e| anyhow::anyhow!("monitor.redact.extra_patterns: {e:?}"))?;
        if let Some(p) = &policy {
            redactor
                .set_extra_patterns(PatternScope::Host, &p.redact_patterns)
                .map_err(|e| anyhow::anyhow!("policy redact_patterns: {e:?}"))?;
        }

        let dir = sandbox_dir.join("activity");
        let mut writer = ActivityWriter::open(
            &dir,
            WriterOptions {
                max_total_bytes: monitor.max_size_bytes,
                ..WriterOptions::default()
            },
        )?;
        let epoch = writer.epoch().to_owned();
        let (detect_tx, detect_rx) = sync_channel(DETECT_QUEUE);
        let detect_dropped = Arc::new(AtomicU64::new(0));
        writer.set_observer(detect_tx, detect_dropped.clone());
        let (recorder, handle) =
            Recorder::start(writer, redactor.clone(), RecorderOptions::default());

        let run_id = format!("{}:{}", config.name, epoch);
        let mut cfg = RawEvent::new(Source::Host, kind::MONITOR_CONFIG)
            .field("run_id", run_id.as_str())
            .field("agent", agent_type(&config.image))
            .field("image", config.image.as_str())
            .field("front_door", front_door_name())
            .field("pty", on(MonitorSource::Pty))
            .field(
                "layers",
                serde_json::json!({
                    "net": on(MonitorSource::Net),
                    "fs": on(MonitorSource::Fs),
                    "proc": on(MonitorSource::Proc),
                    "exec": on(MonitorSource::Exec),
                    "pty": on(MonitorSource::Pty),
                    "console": on(MonitorSource::Console),
                }),
            )
            .field("max_size_bytes", monitor.max_size_bytes)
            .field("policy", if policy.is_some() { "host" } else { "none" });
        if let Some(u) = &config.user {
            cfg = cfg.field("user", u.as_str());
        }
        if !config.labels.is_empty() {
            let labels: std::collections::BTreeMap<&str, &str> = config
                .labels
                .iter()
                .map(|(k, v)| (k.as_str(), v.as_str()))
                .collect();
            cfg = cfg.field("labels", serde_json::to_value(labels).unwrap_or_default());
        }
        handle.record(cfg);

        let baseline = Profile::path(
            &nanosb_host::supervisor::nanosb_home().join("monitor"),
            agent_type(&config.image),
        )
        .and_then(|p| match Profile::load(&p) {
            Ok(b) => b,
            Err(e) => {
                warn!("agent baseline not used: {e}");
                None
            }
        });
        let detect = match start_detector(&dir, detect_rx, detect_dropped, handle.clone(), baseline)
        {
            Ok(t) => Some(t),
            Err(e) => {
                warn!("live detection is off: {e}");
                missing(&handle, "detect", "live detector failed to start");
                None
            }
        };

        // Every collector below starts only when its layer is on. One that is
        // on and fails refuses the start and stops what already started.
        let mut capture = Self {
            recorder,
            handle: handle.clone(),
            console: None,
            net: None,
            #[cfg(unix)]
            proc: None,
            #[cfg(unix)]
            fs: None,
            dir: dir.clone(),
            pty: on(MonitorSource::Pty),
            exec_layer: on(MonitorSource::Exec),
            #[cfg(unix)]
            exec: None,
            detect,
        };
        match capture.start_collectors(sandbox_dir, config, &on) {
            Ok(()) => Ok(Some(capture)),
            Err(e) => {
                capture.shutdown(None);
                Err(e)
            }
        }
    }

    fn start_collectors(
        &mut self,
        sandbox_dir: &Path,
        config: &SandboxConfig,
        on: &dyn Fn(MonitorSource) -> bool,
    ) -> Result<(), StartError> {
        let handle = self.handle.clone();
        if on(MonitorSource::Console) {
            self.console = Some(
                start_console(&self.dir, handle.clone())
                    .map_err(|e| unavailable(MonitorSource::Console, format!("{e:#}")))?,
            );
        }
        if !on(MonitorSource::Net) {
        } else if !config.network.enabled {
            // The VM gets neither virtio-net nor TSI (the runtime disables
            // libkrun's implicit vsock), so there is no traffic to record.
            handle.record(
                RawEvent::new(Source::Sensor, kind::COVERAGE_NOT_APPLICABLE)
                    .field("source", "net")
                    .field("reason", "networking is disabled (no virtio-net, no TSI)"),
            );
        } else if cfg!(unix) {
            self.net = Some(
                NetCollector::start(sandbox_dir, resolvers(config), handle.clone())
                    .map_err(|e| unavailable(MonitorSource::Net, e.to_string()))?,
            );
        } else {
            return Err(unavailable(
                MonitorSource::Net,
                "this build has no network tap",
            ));
        }
        if on(MonitorSource::Proc) {
            #[cfg(unix)]
            {
                self.proc = Some(
                    ProcCollector::start(sandbox_dir, handle.clone())
                        .map_err(|e| unavailable(MonitorSource::Proc, e.to_string()))?,
                );
            }
            // No collector for the relay's stream on this target: the
            // firmware check above already refuses; should it ever pass,
            // the layer still cannot run, and the reason says so.
            #[cfg(not(unix))]
            return Err(unavailable(
                MonitorSource::Proc,
                match kernel_sensor_unavailable() {
                    Some(reason) => reason,
                    None => "the kernel sensor's collector is not available on this platform"
                        .to_string(),
                },
            ));
        }
        if on(MonitorSource::Fs) {
            #[cfg(unix)]
            {
                self.fs = Some(
                    FsCollector::start(sandbox_dir, fs_mounts(config), handle.clone())
                        .map_err(|e| unavailable(MonitorSource::Fs, e.to_string()))?,
                );
            }
            #[cfg(not(unix))]
            return Err(unavailable(
                MonitorSource::Fs,
                "this build has no file activity tap",
            ));
        }
        Ok(())
    }

    /// Takes over `public` (the exec socket clients use) and forwards it to
    /// `raw`, where libkrun must listen instead. Records the exec channel.
    #[cfg(unix)]
    pub fn start_exec_proxy(
        &mut self,
        public: &Path,
        raw: &Path,
    ) -> Result<Option<super::exec_proxy::ExecProxy>, StartError> {
        // `exec` off: no exec.* events. `pty` still needs the decoder (terminal
        // output belongs to exec sessions), so the tap runs with exec events
        // muted. Both off: the proxy forwards without a tap.
        if !self.exec_layer && !self.pty {
            // Neither layer is on, so nothing is promised: a proxy that cannot
            // start only means the exec channel is not forwarded for recording.
            return match super::exec_proxy::ExecProxy::start(public, raw, None) {
                Ok(p) => Ok(Some(p)),
                Err(e) => {
                    warn!("exec channel proxy did not start: {e}");
                    Ok(None)
                }
            };
        }
        let (tap, thread) = super::exec_tap::start(
            self.handle.clone(),
            self.pty.then(|| self.dir.clone()),
            self.exec_layer,
        );
        match super::exec_proxy::ExecProxy::start(public, raw, Some(tap.clone())) {
            Ok(proxy) => {
                if self.exec_layer {
                    started(&self.handle, "exec");
                }
                self.exec = Some((tap, thread));
                Ok(Some(proxy))
            }
            Err(e) => {
                drop(tap);
                let _ = thread.join();
                let layer = if self.exec_layer {
                    MonitorSource::Exec
                } else {
                    MonitorSource::Pty
                };
                Err(unavailable(
                    layer,
                    format!("exec proxy failed to start: {e}"),
                ))
            }
        }
    }

    /// The redactor seeded for this sandbox; shared with the raw-log writers.
    pub fn redactor(&self) -> Arc<Redactor> {
        self.handle.redactor().clone()
    }

    /// Stops everything after a failed start; records no workload exit.
    pub fn abort(self) {
        self.shutdown(None);
    }

    /// Whether the `proc` layer's collector runs: the VM then needs the
    /// guest agent that runs the kernel-sensor relay.
    pub fn kernel_sensor_on(&self) -> bool {
        #[cfg(unix)]
        return self.proc.is_some();
        #[cfg(not(unix))]
        false
    }

    pub fn console(&self) -> Option<ConsoleTap> {
        self.console.as_ref().map(|(tap, _)| tap.clone())
    }

    /// The VM booted and runs the workload: from here the kernel sensor
    /// must start within its boot deadline.
    pub fn workload_started(&self, config: &SandboxConfig, pid: Option<i32>) {
        self.vm_started(pid);
        if !self.exec_layer {
            return;
        }
        let mut argv: Vec<&str> = config.command.iter().map(String::as_str).collect();
        argv.extend(config.command_args.iter().map(String::as_str));
        let mut names: Vec<&str> = config.env.keys().map(String::as_str).collect();
        names.sort_unstable();
        let mut e = RawEvent::new(Source::Exec, kind::EXEC_REQUEST)
            .field("channel", "workload")
            .field("argv", argv)
            .field("env_names", names);
        if let Some(u) = &config.user {
            e = e.field("user", u.as_str());
        }
        if let Some(pid) = pid {
            e = e.field("vm_pid", pid);
        }
        self.handle.record(e);
    }

    /// The VM runs again after a restart (records no workload start).
    pub fn vm_started(&self, #[allow(unused_variables)] pid: Option<i32>) {
        #[cfg(unix)]
        if let Some(p) = &self.proc {
            p.vm_started(pid);
        }
    }

    /// The supervisor starts stopping the VM (a stop or a restart): the
    /// kernel sensor's stream ending is expected from here.
    pub fn vm_stopping(&self) {
        #[cfg(unix)]
        if let Some(p) = &self.proc {
            p.vm_stopping();
        }
    }

    /// The VM is about to boot again: the new boot's relay is accepted.
    pub fn vm_rebooting(&self) {
        #[cfg(unix)]
        if let Some(p) = &self.proc {
            p.vm_rebooting();
        }
    }

    /// The VM ended on its own with `exit_code`. With the `proc` layer on,
    /// the run was monitored to its end only if the relay sent its final
    /// heartbeat (the guest init drained it, design §4.1). Otherwise, with
    /// a relay that announced the drain or never started, the sensor did
    /// not run to the end (the guest init stopped the VM, exit code
    /// [`runtime::MONITOR_STOP_EXIT`]; or the VM ended without init's
    /// drain, e.g. a `reboot(2)` from the workload): the cause is recorded
    /// unless one is already, and the failure returned. `None`: monitored
    /// to the end, an older init (no drain announced), or the `proc` layer
    /// is off; the exit code is then the workload's own.
    pub fn vm_ended_on_its_own(&self, exit_code: i32) -> Option<StartError> {
        #[cfg(unix)]
        if let Some(p) = &self.proc {
            // The collector answers once the frames already received are
            // read (the final heartbeat may still be in the socket); it
            // bounds that read itself (`END_READ`) and records the cause.
            // No answer in time is recorded here.
            let failed = p.ask_end(
                &self.handle,
                |tx| VmEvent::Ended(exit_code, tx),
                exit_code,
                END_READ + END_ANSWER_MARGIN,
                NO_ANSWER_AT_END,
            );
            if !failed {
                return None;
            }
            return Some(unavailable(
                MonitorSource::Proc,
                p.failure().unwrap_or_else(|| {
                    "the VM ended before the kernel sensor's final drain".to_string()
                }),
            ));
        }
        let _ = exit_code;
        None
    }

    /// A graceful stop (`nanosb stop`, a restart): with a relay that
    /// announced the guest init's drain, ask it to have init end the
    /// workload, so that init's own drain runs before the VM ends. `false`:
    /// not possible (no such relay); stop the VM directly.
    pub fn request_guest_stop(&self) -> bool {
        #[cfg(unix)]
        if let Some(p) = &self.proc {
            let (tx, rx) = std::sync::mpsc::channel();
            p.send(VmEvent::GuestStop(tx));
            return rx.recv_timeout(Duration::from_secs(2)).unwrap_or(false);
        }
        false
    }

    /// A graceful stop ended the VM (exit code `code`): monitored to the end
    /// only with the relay's final heartbeat. Without it, from a relay that
    /// announced the drain, `sensor.dead` is recorded ("the guest init
    /// stopped the VM during a graceful stop" for 122, "the VM ended during
    /// a graceful stop without the final drain" otherwise) and the failure
    /// returned. A collector that does not answer in time is a failure too,
    /// recorded as `sensor.gap` with that cause.
    pub fn graceful_end(&self, code: i32) -> Option<StartError> {
        #[cfg(unix)]
        if let Some(p) = &self.proc {
            let failed = p.ask_end(
                &self.handle,
                |tx| VmEvent::GracefulEnded(code, tx),
                code,
                END_READ + END_ANSWER_MARGIN,
                NO_ANSWER_AFTER_GRACEFUL_STOP,
            );
            if !failed {
                return None;
            }
            return Some(unavailable(
                MonitorSource::Proc,
                p.failure()
                    .unwrap_or_else(|| NO_ANSWER_AFTER_GRACEFUL_STOP.to_string()),
            ));
        }
        let _ = code;
        None
    }

    /// A forced stop (timeout, disk quota, a second or forced stop): ask the
    /// relay to drain now and wait at most `wait` for its final heartbeat.
    /// Without it the loss is recorded (`sensor.gap`, "stopped by the host
    /// before the final drain"). Nothing to do without a relay that
    /// announced the drain.
    pub fn drain_before_kill(&self, wait: Duration) {
        #[cfg(unix)]
        if let Some(p) = &self.proc {
            let (tx, rx) = std::sync::mpsc::channel();
            p.send(VmEvent::DrainNow(wait, tx));
            let _ = rx.recv_timeout(wait + Duration::from_secs(1));
        }
        let _ = wait;
    }

    /// A layer that is on stopped running: the sandbox must stop (fail
    /// closed). The cause is already recorded in the activity log.
    pub fn layer_failure(&self) -> Option<StartError> {
        #[cfg(unix)]
        if let Some(reason) = self.proc.as_ref().and_then(ProcCollector::failure) {
            return Some(unavailable(MonitorSource::Proc, reason));
        }
        None
    }

    /// Call after the console readers ended.
    pub fn finish(self, exit_code: i32) {
        self.shutdown(Some(exit_code));
    }

    /// Stops every collector and closes the log. `None`: the start failed, so
    /// there is no workload exit to record.
    fn shutdown(#[allow(unused_mut)] mut self, exit_code: Option<i32>) {
        #[cfg(unix)]
        if let Some((tap, thread)) = self.exec.take() {
            // The proxy is stopped and the VM gone, so the pumps end and drop
            // their tap clones; bound the wait anyway.
            drop(tap);
            let start = Instant::now();
            while !thread.is_finished() && start.elapsed() < Duration::from_secs(5) {
                std::thread::sleep(Duration::from_millis(20));
            }
            if thread.is_finished() {
                let _ = thread.join();
            } else {
                warn!("exec channel recorder did not stop in time");
            }
        }
        let Self {
            recorder,
            handle,
            console,
            net,
            detect,
            exec_layer,
            #[cfg(unix)]
            proc,
            #[cfg(unix)]
            fs,
            ..
        } = self;
        if let Some((tap, thread)) = console {
            drop(tap);
            let _ = thread.join();
        }
        #[cfg(unix)]
        if let Some(p) = proc {
            p.stop();
        }
        #[cfg(unix)]
        if let Some(f) = fs {
            f.stop();
        }
        if let Some(n) = net {
            n.stop();
        }
        if let (true, Some(code)) = (exec_layer, exit_code) {
            handle.record(
                RawEvent::new(Source::Exec, kind::EXEC_EXIT)
                    .field("channel", "workload")
                    .field("code", code),
            );
        }
        handle.record(RawEvent::new(Source::Sensor, kind::SENSOR_STOP).field("source", "host"));
        if let Err(e) = recorder.shutdown() {
            warn!("activity log was not closed cleanly: {e}");
        }
        // The writer is gone, so the detector's queue ends; it finishes the
        // events still queued (into findings.jsonl only: the log is closed).
        if let Some(t) = detect {
            let start = Instant::now();
            while !t.is_finished() && start.elapsed() < Duration::from_secs(5) {
                std::thread::sleep(Duration::from_millis(20));
            }
            if t.is_finished() {
                let _ = t.join();
            } else {
                warn!("live detector did not stop in time");
            }
        }
    }
}

/// Runs the rule set on every stored event as it is written. Each finding
/// goes to `findings.jsonl` with copies of its evidence events and is
/// recorded as a `detect.finding` event (design §9).
fn start_detector(
    dir: &Path,
    rx: std::sync::mpsc::Receiver<String>,
    dropped: Arc<AtomicU64>,
    handle: RecorderHandle,
    baseline: Option<Profile>,
) -> std::io::Result<JoinHandle<()>> {
    use std::io::Write;
    let mut opts = std::fs::OpenOptions::new();
    opts.create(true).append(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut opts, 0o600);
    let mut file = opts.open(dir.join("findings.jsonl"))?;
    std::thread::Builder::new()
        .name("activity-detect".into())
        .spawn(move || {
            let mut detector = Detector::new(baseline);
            // The stored lines as they are: parsed again only for a finding's evidence.
            let mut recent: std::collections::VecDeque<(u64, String)> =
                std::collections::VecDeque::with_capacity(EVIDENCE_RING);
            let mut per_rule: std::collections::BTreeMap<&'static str, u64> = Default::default();
            let mut reported_lost = 0;
            while let Ok(line) = rx.recv() {
                let lost = dropped.load(Ordering::Relaxed);
                if lost > reported_lost {
                    handle.record(
                        RawEvent::new(Source::Sensor, kind::SENSOR_LOST)
                            .field("source", "detect")
                            .field("reason", "queue")
                            .field("events", lost - reported_lost),
                    );
                    reported_lost = lost;
                }
                let Ok(ev) = serde_json::from_str::<nanosb_monitor::StoredEvent>(&line) else {
                    continue;
                };
                let findings = detector.feed(&ev);
                if recent.len() == EVIDENCE_RING {
                    recent.pop_front();
                }
                recent.push_back((ev.seq, line));
                for f in findings {
                    let n = per_rule.entry(f.rule).or_default();
                    *n += 1;
                    if *n > FINDINGS_PER_RULE {
                        continue;
                    }
                    let events: Vec<serde_json::Value> = recent
                        .iter()
                        .filter(|(s, _)| *s == f.seq || f.evidence.contains(s))
                        .filter_map(|(_, l)| serde_json::from_str(l).ok())
                        .collect();
                    let record = serde_json::json!({ "finding": &f, "events": events });
                    let _ = writeln!(file, "{record}");
                    handle.record(
                        RawEvent::new(Source::Detect, kind::DETECT_FINDING)
                            .field("rule", f.rule)
                            .field("severity", f.severity.as_str())
                            .field("summary", f.summary.as_str())
                            .field("trigger_seq", f.seq)
                            .field("evidence", f.evidence.clone()),
                    );
                }
            }
            let suppressed: std::collections::BTreeMap<&str, u64> = per_rule
                .into_iter()
                .filter(|(_, n)| *n > FINDINGS_PER_RULE)
                .map(|(r, n)| (r, n - FINDINGS_PER_RULE))
                .collect();
            if !suppressed.is_empty() {
                let _ = writeln!(file, "{}", serde_json::json!({ "suppressed": suppressed }));
            }
        })
}

/// Why the guest kernel sensor cannot run on the installed firmware (`None`:
/// it can): no eBPF overlay, or one older than this runtime needs. Tests
/// never look at the host's firmware, so they do not depend on the machine
/// they run on; the collector itself is tested directly.
#[cfg(not(test))]
fn kernel_sensor_unavailable() -> Option<String> {
    #[cfg(unix)]
    {
        runtime::firmware::kernel_sensor_firmware().unavailable_reason()
    }
    #[cfg(not(unix))]
    {
        runtime::firmware::KernelSensorFirmware::Missing.unavailable_reason()
    }
}

#[cfg(test)]
fn kernel_sensor_unavailable() -> Option<String> {
    runtime::firmware::KernelSensorFirmware::Missing.unavailable_reason()
}

/// The DNS servers the runtime gives this sandbox.
fn resolvers(config: &SandboxConfig) -> Vec<Ipv4Addr> {
    if config.network.dns.is_empty() {
        return runtime::DEFAULT_DNS
            .iter()
            .filter_map(|d| d.parse().ok())
            .collect();
    }
    let dns = config.network.dns.iter();
    dns.filter_map(|d| d.to_string().parse().ok()).collect()
}

/// A redactor that knows this sandbox's secrets: its environment, and the
/// values staged for it in files (agent config, agent login state). Used for
/// the activity log and the raw logs alike, monitored or not (design §8.9).
pub fn seeded_redactor(sandbox_dir: &Path, config: &SandboxConfig) -> Arc<Redactor> {
    let r = Arc::new(Redactor::with_random_key());
    for (name, value) in &config.env {
        r.add_env(name, value);
    }
    for sub in ["config", "state"] {
        nanosb_monitor::seed_from_dir(&r, &sandbox_dir.join(sub));
    }
    r
}

fn started(handle: &RecorderHandle, source: &str) {
    handle.record(RawEvent::new(Source::Sensor, kind::SENSOR_START).field("source", source));
}

fn missing(handle: &RecorderHandle, source: &str, reason: &str) {
    handle.record(
        RawEvent::new(Source::Sensor, kind::COVERAGE_MISSING)
            .field("source", source)
            .field("reason", reason),
    );
}

fn start_console(
    dir: &Path,
    handle: RecorderHandle,
) -> anyhow::Result<(ConsoleTap, JoinHandle<()>)> {
    const SESSIONS: [&str; 2] = ["console", "console-stderr"];
    let mut streams = Vec::new();
    for session in SESSIONS {
        let log = PtyLogWriter::open(dir, session, DEFAULT_PTY_SESSION_BYTES)?;
        streams.push((session, log, handle.redactor().stream(), 0u64, false));
    }
    let (tx, rx) = sync_channel::<(usize, Vec<u8>)>(CONSOLE_QUEUE);
    let dropped = Arc::new(AtomicU64::new(0));
    let tap = ConsoleTap {
        tx,
        dropped: dropped.clone(),
    };
    started(&handle, "pty");
    let thread = std::thread::Builder::new()
        .name("activity-console".into())
        .spawn(move || {
            let mut last_index = Instant::now();
            let mut failed = false;
            loop {
                let msg = rx.recv_timeout(TICK);
                if let Ok((i, data)) = &msg {
                    if let Some((_, log, redactor, bytes, truncated)) = streams.get_mut(*i) {
                        *bytes += data.len() as u64;
                        match log.append(redactor.push(data)) {
                            Ok(kept) => *truncated |= !kept,
                            Err(e) if !failed => {
                                failed = true;
                                warn!("terminal recording failed: {e}");
                            }
                            Err(_) => {}
                        }
                    }
                }
                let ended = matches!(msg, Err(RecvTimeoutError::Disconnected));
                // One index event per second at most, not one per chunk.
                if ended || last_index.elapsed() >= TICK {
                    last_index = Instant::now();
                    for (session, _, _, bytes, truncated) in &mut streams {
                        if *bytes > 0 {
                            handle.record(
                                RawEvent::new(Source::Pty, kind::PTY_CHUNK)
                                    .field("session", *session)
                                    .field("bytes", std::mem::take(bytes))
                                    .field("truncated", *truncated),
                            );
                        }
                    }
                    let lost = dropped.swap(0, Ordering::Relaxed);
                    if lost > 0 {
                        handle.record(
                            RawEvent::new(Source::Sensor, kind::SENSOR_LOST)
                                .field("source", "pty")
                                .field("bytes", lost),
                        );
                    }
                }
                if ended {
                    break;
                }
            }
            for (_, mut log, redactor, ..) in streams {
                let _ = log.append(redactor.finish());
            }
        })?;
    Ok((tap, thread))
}

#[cfg(unix)]
struct NetCollector {
    socket: PathBuf,
    stop: Arc<AtomicBool>,
    thread: JoinHandle<()>,
}

/// The network tap socket is a Unix datagram socket; elsewhere (Windows)
/// network capture is reported as `coverage.missing`.
#[cfg(not(unix))]
struct NetCollector;

#[cfg(not(unix))]
impl NetCollector {
    fn start(_: &Path, _: Vec<Ipv4Addr>, _: RecorderHandle) -> anyhow::Result<Self> {
        anyhow::bail!("network capture needs a Unix datagram socket")
    }

    fn stop(self) {}
}

#[cfg(unix)]
impl NetCollector {
    fn start(
        sandbox_dir: &Path,
        resolvers: Vec<Ipv4Addr>,
        handle: RecorderHandle,
    ) -> anyhow::Result<Self> {
        use std::os::unix::{fs::PermissionsExt, net::UnixDatagram};
        let socket = sandbox_dir.join("net-audit.sock");
        let _ = std::fs::remove_file(&socket);
        let rx = UnixDatagram::bind(&socket)?;
        std::fs::set_permissions(&socket, std::fs::Permissions::from_mode(0o600))?;
        // macOS defaults to 4 KiB, less than one datagram of the tap.
        set_receive_buffer(&rx, 4 * 1024 * 1024)?;
        rx.set_read_timeout(Some(TICK))?;
        // Inherited by the VM process, which hands the socket to libkrun.
        std::env::set_var(runtime::NET_AUDIT_SOCKET_ENV, &socket);
        started(&handle, "net");
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = stop.clone();
        let thread = std::thread::Builder::new()
            .name("activity-net".into())
            .spawn(move || {
                let mut tracker = FlowTracker::new(resolvers);
                let mut buf = vec![0u8; 64 * 1024];
                let mut out = Vec::new();
                let mut last_tick = Instant::now();
                loop {
                    match rx.recv(&mut buf) {
                        Ok(n) => tracker.datagram(&buf[..n], Instant::now(), &mut out),
                        // Nothing waiting: only now is it safe to stop.
                        Err(_) if stopped.load(Ordering::SeqCst) => break,
                        Err(_) => {}
                    }
                    if last_tick.elapsed() >= TICK {
                        last_tick = Instant::now();
                        tracker.tick(last_tick, &mut out);
                    }
                    for e in out.drain(..) {
                        handle.record(e);
                    }
                }
                tracker.finish(Instant::now(), &mut out);
                for e in out {
                    handle.record(e);
                }
            })?;
        Ok(Self {
            socket,
            stop,
            thread,
        })
    }

    fn stop(self) {
        self.stop.store(true, Ordering::SeqCst);
        let _ = self.thread.join();
        let _ = std::fs::remove_file(&self.socket);
    }
}

/// Share tag -> guest mount point, as the runtime registers them: the root
/// share is `/dev/root`, `mounts` are `mount<N>` in order (virtiofs and bind
/// mounts that are not disk images), extra mounts carry their own tag.
#[cfg(unix)]
fn fs_mounts(config: &SandboxConfig) -> std::collections::HashMap<String, String> {
    use runtime::config::MountType;
    let mut m = std::collections::HashMap::from([("/dev/root".to_string(), "/".to_string())]);
    let mut n = 0;
    for mount in &config.mounts {
        // As the runtime: disk images become block devices, not shares.
        if mount.disk_image.is_none()
            && (mount.mount_type == MountType::VirtioFs || mount.mount_type == MountType::Bind)
        {
            m.insert(format!("mount{n}"), mount.container_path.clone());
            n += 1;
        }
    }
    for e in &config.extra_mounts {
        m.insert(e.tag.clone(), e.target.clone());
    }
    m
}

/// Virtiofs file activity records from the VMM, one per datagram.
#[cfg(unix)]
struct FsCollector {
    socket: PathBuf,
    stop: Arc<AtomicBool>,
    thread: JoinHandle<()>,
}

#[cfg(unix)]
impl FsCollector {
    fn start(
        sandbox_dir: &Path,
        mounts: std::collections::HashMap<String, String>,
        handle: RecorderHandle,
    ) -> anyhow::Result<Self> {
        use std::os::unix::{fs::PermissionsExt, net::UnixDatagram};
        let socket = sandbox_dir.join("fs-audit.sock");
        let _ = std::fs::remove_file(&socket);
        let rx = UnixDatagram::bind(&socket)?;
        std::fs::set_permissions(&socket, std::fs::Permissions::from_mode(0o600))?;
        set_receive_buffer(&rx, 4 * 1024 * 1024)?;
        rx.set_read_timeout(Some(TICK))?;
        // Inherited by the VM process, which hands the socket to libkrun.
        std::env::set_var(runtime::FS_AUDIT_SOCKET_ENV, &socket);
        started(&handle, "fs");
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = stop.clone();
        let thread = std::thread::Builder::new()
            .name("activity-fs".into())
            .spawn(move || {
                let mut parser = nanosb_monitor::fsaudit::FsAuditParser::new(mounts);
                let mut buf = vec![0u8; 16 * 1024];
                let mut out = Vec::new();
                loop {
                    match rx.recv(&mut buf) {
                        Ok(n) => parser.push(&buf[..n], &mut out),
                        Err(_) if stopped.load(Ordering::SeqCst) => break,
                        Err(_) => {}
                    }
                    for e in out.drain(..) {
                        handle.record(e);
                    }
                }
                handle.record(
                    RawEvent::new(Source::Sensor, kind::SENSOR_STOP)
                        .field("source", "fs")
                        .field("read_only_opens", parser.read_opens)
                        .field("malformed", parser.malformed),
                );
            })?;
        Ok(Self {
            socket,
            stop,
            thread,
        })
    }

    fn stop(self) {
        self.stop.store(true, Ordering::SeqCst);
        let _ = self.thread.join();
        let _ = std::fs::remove_file(&self.socket);
        std::env::remove_var(runtime::FS_AUDIT_SOCKET_ENV);
    }
}

/// The guest kernel-sensor relay's stream (eBPF kernel-sensor design §4.3):
/// one connection per boot on `monitor.sock`, binary records into `proc.*` /
/// `fs.local.*` events.
///
/// Fails closed: with the `proc` layer on, a sensor that is not running is a
/// reason to stop the sandbox ([`ProcCollector::failure`]; the supervisor
/// polls it). Each cause is recorded in the activity log first.
#[cfg(unix)]
struct ProcCollector {
    socket: PathBuf,
    stop: Arc<AtomicBool>,
    vm_pid: Arc<std::sync::atomic::AtomicI32>,
    vm: std::sync::Mutex<std::sync::mpsc::Sender<VmEvent>>,
    failure: Arc<std::sync::Mutex<Option<String>>>,
    thread: JoinHandle<()>,
}

/// What the supervisor tells the proc collector about the VM.
#[cfg(unix)]
enum VmEvent {
    /// The VM (re)started: the boot deadline runs from here.
    Started(Instant),
    /// The supervisor is stopping the VM: the stream's end is expected.
    Stopping,
    /// The VM is about to boot again: accept the new boot's relay.
    Rebooting,
    /// The VM ended on its own with this exit code; the answer says whether
    /// the run counts as a monitoring failure
    /// ([`ActivityCapture::vm_ended_on_its_own`]).
    Ended(i32, std::sync::mpsc::Sender<bool>),
    /// A graceful stop: ask the relay to have the guest init end the
    /// workload (a `Stop` frame); the answer says whether it was sent.
    GuestStop(std::sync::mpsc::Sender<bool>),
    /// A forced stop: ask the relay to drain now (a `Drain` frame); the
    /// answer says whether its final heartbeat arrived within the wait.
    DrainNow(Duration, std::sync::mpsc::Sender<bool>),
    /// A graceful stop ended the VM with this exit code; the answer says
    /// whether that was a monitoring failure (no final heartbeat).
    GracefulEnded(i32, std::sync::mpsc::Sender<bool>),
}

/// The proc collector's timers (design §4.3, `docs/protocol/activity-relay.md`).
#[cfg(unix)]
#[derive(Clone, Copy)]
struct RelayTimings {
    /// Heartbeat silence that stops the sandbox: three missed heartbeats
    /// (the relay sends one every 2 s).
    gap: Duration,
    /// From the VM's start to the relay's hello and first heartbeat. The
    /// relay is ready about 0.72 s after its start (design §4.4); the rest
    /// is margin for a slow or loaded host.
    boot: Duration,
    /// How long the stream may have ended before the supervisor starts
    /// stopping the VM, before it counts as the relay dying (the stream also
    /// ends when the guest shuts down on its own).
    eof_grace: Duration,
}

/// How long the collector reads what the relay's stream still holds when
/// the VM ended on its own, before it decides; reading longer is a failure
/// with its own cause.
#[cfg(unix)]
const END_READ: Duration = Duration::from_secs(2);

/// How long past [`END_READ`] the supervisor waits for the collector's
/// answer about a VM's end.
#[cfg(unix)]
const END_ANSWER_MARGIN: Duration = Duration::from_secs(5);

/// The collector did not say in time whether the run was monitored to its
/// end: recorded as `sensor.gap`, and the run fails closed.
#[cfg(unix)]
const NO_ANSWER_AT_END: &str = "the activity collector did not answer within 7 s of the VM's \
     end: the run's end is not proven monitored";
#[cfg(unix)]
const NO_ANSWER_AFTER_GRACEFUL_STOP: &str = "the activity collector did not answer within 7 s \
     of a graceful stop's end: the run's end is not proven monitored";

/// How often the proc collector checks its deadlines: a failure is seen at
/// most this much after its deadline (plus the supervisor's 25 ms loop).
#[cfg(unix)]
const PROC_TICK: Duration = Duration::from_millis(250);

/// How long the host may be behind the relay's stream (bytes waiting on
/// the socket that it has not read yet) without that counting as the
/// relay's silence: the heartbeats sit in the stream behind the records
/// the host still has to record, as after a flood of calls in the guest.
/// Past this, the gap counts again.
#[cfg(unix)]
const HOST_BEHIND_MAX: Duration = Duration::from_secs(60);

/// Whether the heartbeat clock stands still: the VM is suspended, or the
/// host has been behind the stream since `behind_since` for less than
/// [`HOST_BEHIND_MAX`].
#[cfg(unix)]
fn gap_clock_stopped(suspended: bool, behind_since: Option<Instant>, now: Instant) -> bool {
    suspended || behind_since.is_some_and(|t| now.saturating_duration_since(t) < HOST_BEHIND_MAX)
}

/// Bytes waiting to be read on `s`.
#[cfg(unix)]
fn pending_bytes(s: &std::os::unix::net::UnixStream) -> usize {
    use std::os::fd::AsRawFd;
    let mut n: libc::c_int = 0;
    // SAFETY: FIONREAD writes one int into `n`.
    if unsafe { libc::ioctl(s.as_raw_fd(), libc::FIONREAD, &mut n) } == 0 {
        n.max(0) as usize
    } else {
        0
    }
}

#[cfg(unix)]
const RELAY_TIMINGS: RelayTimings = RelayTimings {
    gap: Duration::from_secs(6),
    boot: Duration::from_secs(30),
    eof_grace: Duration::from_secs(5),
};

#[cfg(unix)]
impl ProcCollector {
    fn start(sandbox_dir: &Path, handle: RecorderHandle) -> anyhow::Result<Self> {
        Self::start_with(sandbox_dir, handle, RELAY_TIMINGS)
    }

    fn start_with(
        sandbox_dir: &Path,
        handle: RecorderHandle,
        timings: RelayTimings,
    ) -> anyhow::Result<Self> {
        use std::os::unix::{fs::PermissionsExt, net::UnixListener};
        let socket = sandbox_dir.join("monitor.sock");
        let _ = std::fs::remove_file(&socket);
        let listener = UnixListener::bind(&socket)?;
        std::fs::set_permissions(&socket, std::fs::Permissions::from_mode(0o600))?;
        listener.set_nonblocking(true)?;
        // Inherited by the VM process, which bridges the relay's vsock port.
        std::env::set_var(runtime::MONITOR_SOCKET_ENV, &socket);
        let stop = Arc::new(AtomicBool::new(false));
        let vm_pid = Arc::new(std::sync::atomic::AtomicI32::new(0));
        let failure = Arc::new(std::sync::Mutex::new(None));
        let (tx, rx) = std::sync::mpsc::channel();
        let io = ProcIo {
            listener,
            handle,
            stop: stop.clone(),
            vm_pid: vm_pid.clone(),
            vm: rx,
            failure: failure.clone(),
        };
        let thread = std::thread::Builder::new()
            .name("activity-proc".into())
            .spawn(move || run_proc(io, timings))?;
        Ok(Self {
            socket,
            stop,
            vm_pid,
            vm: std::sync::Mutex::new(tx),
            failure,
            thread,
        })
    }

    fn send(&self, e: VmEvent) {
        if let Ok(tx) = self.vm.lock() {
            let _ = tx.send(e);
        }
    }

    /// The VM runs (first boot or after a reboot): `pid` is its process.
    fn vm_started(&self, pid: Option<i32>) {
        if let Some(pid) = pid {
            self.vm_pid.store(pid, Ordering::Relaxed);
        }
        self.send(VmEvent::Started(Instant::now()));
    }

    fn vm_stopping(&self) {
        self.send(VmEvent::Stopping);
    }

    fn vm_rebooting(&self) {
        self.send(VmEvent::Rebooting);
    }

    /// Ask the collector whether the VM's end (exit code `code`) was a
    /// monitoring failure, waiting at most `wait` for its answer. Without
    /// an answer the collector cannot have recorded a cause (it is busy or
    /// gone), so it is recorded from here: `sensor.gap` with `no_answer`,
    /// unless a cause is already known. That is a failure as well.
    fn ask_end(
        &self,
        handle: &RecorderHandle,
        ask: impl FnOnce(std::sync::mpsc::Sender<bool>) -> VmEvent,
        code: i32,
        wait: Duration,
        no_answer: &str,
    ) -> bool {
        let (tx, rx) = std::sync::mpsc::channel();
        self.send(ask(tx));
        if let Ok(failed) = rx.recv_timeout(wait) {
            return failed;
        }
        if let Ok(mut slot) = self.failure.lock() {
            if slot.is_none() {
                handle.record(
                    RawEvent::new(Source::Sensor, kind::SENSOR_GAP)
                        .field("source", "proc")
                        .field("reason", no_answer)
                        .field("exit_code", code as i64),
                );
                *slot = Some(no_answer.to_string());
            }
        }
        true
    }

    /// Why the sensor is not running, once it is known: the sandbox must stop.
    fn failure(&self) -> Option<String> {
        self.failure.lock().ok().and_then(|f| f.clone())
    }

    fn stop(self) {
        self.stop.store(true, Ordering::SeqCst);
        let start = Instant::now();
        while !self.thread.is_finished() && start.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(20));
        }
        if self.thread.is_finished() {
            let _ = self.thread.join();
        } else {
            warn!("process activity collector did not stop in time");
        }
        let _ = std::fs::remove_file(&self.socket);
        std::env::remove_var(runtime::MONITOR_SOCKET_ENV);
    }
}

/// What the collector does with the connection after a frame.
#[cfg(unix)]
#[derive(Debug, PartialEq, Eq)]
enum Reply {
    Nothing,
    /// The hello is accepted.
    Ack,
    /// The stream is not trusted (or ended with an Error): stop reading it.
    Close,
}

/// The relay's stream as a state machine: frames, the stream's end and the
/// passing of time (injected, so the deadlines are tested without waiting)
/// in; events and a failure out.
#[cfg(unix)]
struct RelayState {
    timings: RelayTimings,
    health: nanosb_monitor::Health,
    parser: Option<nanosb_monitor::ksensor::KsensorParser>,
    /// A heartbeat arrived on this boot's connection: the sensor runs.
    running: bool,
    /// When the last heartbeat arrived (records do not count: a relay that
    /// forwards records but no heartbeats is not healthy).
    last_heartbeat: Option<Instant>,
    /// The frame number due next (Record and Heartbeat frames count from 1).
    next_frame: u64,
    /// Connections on the relay port after this boot's first one.
    extra_diallers: u64,
    programs: u32,
    /// Hello and first heartbeat are due by then (pause-adjusted).
    boot_due: Option<Instant>,
    eof_at: Option<Instant>,
    paused_at: Option<Instant>,
    stopping: bool,
    failure: Option<String>,
    /// This boot's relay sent an accepted hello.
    hello: bool,
    /// It announced the guest init's end-of-workload drain (`Hello::drain`).
    drain: bool,
    /// Its final heartbeat arrived: the run was monitored to its end.
    drained: bool,
}

#[cfg(unix)]
impl RelayState {
    fn new(timings: RelayTimings) -> Self {
        Self {
            timings,
            health: nanosb_monitor::Health::default(),
            parser: None,
            running: false,
            last_heartbeat: None,
            next_frame: 1,
            extra_diallers: 0,
            programs: 0,
            boot_due: None,
            eof_at: None,
            paused_at: None,
            stopping: false,
            failure: None,
            hello: false,
            drain: false,
            drained: false,
        }
    }

    fn failure(&self) -> Option<&str> {
        self.failure.as_deref()
    }

    /// The first reason wins; nothing fails while the VM is being stopped.
    fn fail(&mut self, reason: String) {
        if !self.stopping && self.failure.is_none() {
            self.failure = Some(reason);
        }
    }

    fn vm_started(&mut self, now: Instant) {
        self.stopping = false;
        if !self.running {
            self.boot_due = Some(now + self.timings.boot);
        }
    }

    fn vm_stopping(&mut self) {
        self.stopping = true;
        self.boot_due = None;
        self.eof_at = None;
    }

    /// The old boot's stream is gone; the next connection is the new relay.
    fn reboot(&mut self, out: &mut Vec<RawEvent>) {
        self.end_stream(out);
        self.health.forget("proc");
        self.running = false;
        self.hello = false;
        self.drain = false;
        self.drained = false;
        self.last_heartbeat = None;
        self.next_frame = 1;
        self.programs = 0;
        self.eof_at = None;
    }

    /// The VM ended on its own with `code`: whether that is a monitoring
    /// failure ([`ActivityCapture::vm_ended_on_its_own`]). The first
    /// recorded cause stands; otherwise the cause is recorded here, whether
    /// or not the supervisor is already stopping.
    fn ended(&mut self, code: i32, out: &mut Vec<RawEvent>) -> bool {
        if self.drained {
            // Monitored to the end: `code` is the workload's (122 included).
            return false;
        }
        if self.failure.is_some() {
            return true;
        }
        let stopped_by_init = code == runtime::MONITOR_STOP_EXIT;
        let (kind, reason) = if !self.hello {
            (
                kind::COVERAGE_MISSING,
                if stopped_by_init {
                    "the guest init stopped the VM before the workload started: \
                     the kernel-sensor relay did not become ready"
                } else {
                    "the VM ended before the kernel-sensor relay started"
                },
            )
        } else if !self.drain {
            // An older init: no drain, the VM's own end explains the relay's.
            return false;
        } else if stopped_by_init {
            (
                kind::SENSOR_DEAD,
                "the guest init stopped the VM: the kernel-sensor relay exited or stalled, \
                 its cgroups could not be set up (no cpu controller), or it did not drain \
                 its records at the workload's end; the guest console in supervisor.log \
                 names which",
            )
        } else {
            (
                kind::SENSOR_DEAD,
                "the VM ended without the kernel-sensor relay's final drain \
                 (not through the guest init's end of the workload)",
            )
        };
        self.end_stream(out);
        self.health.forget("proc");
        out.push(
            RawEvent::new(Source::Sensor, kind)
                .field("source", "proc")
                .field("reason", reason)
                .field("exit_code", code as i64),
        );
        self.failure = Some(reason.to_string());
        true
    }

    /// A graceful stop ended the VM: a failure unless the final heartbeat
    /// came (only for a relay that announced the drain).
    fn graceful_ended(&mut self, code: i32, out: &mut Vec<RawEvent>) -> bool {
        if self.drained || !(self.hello && self.drain) {
            return false;
        }
        if self.failure.is_some() {
            return true;
        }
        let reason = if code == runtime::MONITOR_STOP_EXIT {
            "the guest init stopped the VM during a graceful stop"
        } else {
            "the VM ended during a graceful stop without the final drain"
        };
        self.end_stream(out);
        self.health.forget("proc");
        out.push(
            RawEvent::new(Source::Sensor, kind::SENSOR_DEAD)
                .field("source", "proc")
                .field("reason", reason)
                .field("exit_code", code as i64),
        );
        self.failure = Some(reason.to_string());
        true
    }

    /// A forced stop came before the relay's final drain: what the ring
    /// still held is lost, recorded so (not a failure: the host stops it).
    fn drain_missed(&mut self, out: &mut Vec<RawEvent>) {
        out.push(
            RawEvent::new(Source::Sensor, kind::SENSOR_GAP)
                .field("source", "proc")
                .field("reason", "stopped by the host before the final drain"),
        );
    }

    /// Reading the stream at the VM's end took longer than `END_READ`
    /// without the final heartbeat: the run's end is not proven monitored.
    fn end_read_overran(&mut self, out: &mut Vec<RawEvent>) {
        if self.failure.is_some() {
            return;
        }
        let reason = "the activity collector could not read the kernel-sensor relay's \
                      stream to its end within 2 s of the VM's end";
        out.push(
            RawEvent::new(Source::Sensor, kind::SENSOR_GAP)
                .field("source", "proc")
                .field("reason", reason),
        );
        self.failure = Some(reason.to_string());
    }

    /// The VM process ended on its own: as when the supervisor stops it,
    /// the stream's end and the silence that follow are expected.
    fn vm_gone(&mut self) {
        self.vm_stopping();
    }

    /// A second connection on the relay port during a boot. Only the
    /// relay may dial it, and the first dialler is accepted: another
    /// dialler means something else got there (first, or now), so the
    /// stream cannot be trusted and the sandbox stops.
    fn extra_dialler(&mut self, out: &mut Vec<RawEvent>) {
        self.extra_diallers += 1;
        if self.extra_diallers > 1 {
            return; // summed at the end
        }
        out.push(
            RawEvent::new(Source::Sensor, kind::SENSOR_SPOOF)
                .field("source", "proc")
                .field("reason", "another connection on the relay port")
                .field("connections", 1u64),
        );
        self.fail("another process connected to the kernel-sensor relay's port".into());
    }

    /// Extra connections not reported yet (all but the first).
    fn finish(&mut self, out: &mut Vec<RawEvent>) {
        self.end_stream(out);
        if self.extra_diallers > 1 {
            out.push(
                RawEvent::new(Source::Sensor, kind::SENSOR_SPOOF)
                    .field("source", "proc")
                    .field("reason", "another connection on the relay port")
                    .field("connections", self.extra_diallers - 1),
            );
        }
    }

    /// Frames are numbered from 1 without gaps over a reliable stream:
    /// anything else comes from a relay that misbehaves.
    fn sequence(&mut self, frame: u64, out: &mut Vec<RawEvent>) -> Option<Reply> {
        if frame == self.next_frame {
            self.next_frame += 1;
            return None;
        }
        let due = self.next_frame;
        Some(self.refuse(format!("frame {frame} where {due} was due"), out))
    }

    fn pause(&mut self, now: Instant) {
        self.health.pause(now);
        self.paused_at.get_or_insert(now);
    }

    fn resume(&mut self, now: Instant) {
        self.health.resume(now);
        if let Some(at) = self.paused_at.take() {
            let paused = now.saturating_duration_since(at);
            if let Some(d) = self.boot_due.as_mut() {
                *d += paused;
            }
            if let Some(e) = self.eof_at.as_mut() {
                *e += paused;
            }
        }
    }

    fn end_stream(&mut self, out: &mut Vec<RawEvent>) {
        if let Some(mut p) = self.parser.take() {
            p.flush(out);
        }
    }

    /// A refused or broken stream: recorded, then the sandbox stops.
    fn refuse(&mut self, reason: String, out: &mut Vec<RawEvent>) -> Reply {
        out.push(
            RawEvent::new(Source::Sensor, kind::SENSOR_SPOOF)
                .field("source", "proc")
                .field("reason", reason.as_str()),
        );
        self.end_stream(out);
        self.health.forget("proc");
        self.fail(format!(
            "the kernel-sensor relay's stream was refused ({reason})"
        ));
        Reply::Close
    }

    fn frame(
        &mut self,
        frame: Result<
            nanosb_protocol::activity_relay::Frame,
            nanosb_protocol::activity_relay::DecodeError,
        >,
        now: Instant,
        out: &mut Vec<RawEvent>,
    ) -> Reply {
        use nanosb_monitor::ksensor::{Arch, KsensorParser, ABI_VERSION};
        use nanosb_protocol::activity_relay::{Frame, HelloRefused};
        match frame {
            // The decoder lets only the first hello of a connection through.
            Ok(Frame::Hello(h)) => {
                let arch = Arch::from_name(&h.arch);
                match (h.require_sensor(ABI_VERSION), arch) {
                    (Ok(()), Some(arch)) => {
                        self.parser = Some(KsensorParser::new(arch, h.pid));
                        self.hello = true;
                        self.drain = h.drain;
                        // Until the first heartbeat the boot deadline rules.
                        self.health.watch("proc", self.timings.boot, now);
                        Reply::Ack
                    }
                    (Err(HelloRefused::Version(v)), _) => {
                        self.refuse(format!("hello refused: version {v}"), out)
                    }
                    (Err(HelloRefused::Abi { relay, host }), _) => self.refuse(
                        format!("hello refused: record ABI {relay:?}, host {host}"),
                        out,
                    ),
                    (Ok(()), None) => self.refuse(
                        format!(
                            "hello refused: architecture {}",
                            nanosb_monitor::sanitize_for_display(&h.arch)
                        ),
                        out,
                    ),
                }
            }
            Ok(Frame::SensorRecord {
                frame,
                record_type,
                bytes,
            }) => {
                if let Some(r) = self.sequence(frame, out) {
                    return r;
                }
                if let Some(p) = self.parser.as_mut() {
                    p.push(record_type, &bytes, out);
                }
                Reply::Nothing
            }
            Ok(Frame::SensorHeartbeat { frame, status }) => {
                if let Some(r) = self.sequence(frame, out) {
                    return r;
                }
                // Only heartbeats keep the sensor's health (ruling (d)).
                self.health.beat("proc", None, now, out);
                self.last_heartbeat = Some(now);
                if !self.running {
                    self.running = true;
                    self.boot_due = None;
                    self.health.set_gap_after("proc", self.timings.gap);
                    out.push(
                        RawEvent::new(Source::Sensor, kind::SENSOR_START)
                            .field("source", "proc")
                            .field("programs", status.programs)
                            .field("ringbuf_bytes", status.ringbuf_bytes),
                    );
                }
                self.health.lost("proc", status.lost, out);
                if let Some(p) = self.parser.as_mut() {
                    p.flush(out);
                }
                // A live relay never reports fewer programs (design §4.3).
                if status.programs == 0 || status.programs < self.programs {
                    let reason = format!(
                        "the kernel sensor reports {} eBPF programs attached (was {})",
                        status.programs, self.programs
                    );
                    out.push(
                        RawEvent::new(Source::Sensor, kind::SENSOR_DEAD)
                            .field("source", "proc")
                            .field("reason", reason.as_str()),
                    );
                    self.fail(reason);
                }
                self.programs = self.programs.max(status.programs);
                if status.last {
                    // The end-of-workload drain (or the host's Drain) is
                    // complete; the relay waits for this Ack before it lets
                    // init power off.
                    if !self.drained {
                        info!("kernel-sensor relay drained (final heartbeat)");
                    }
                    self.drained = true;
                    return Reply::Ack;
                }
                Reply::Nothing
            }
            Ok(Frame::Error(text)) => {
                // Every Error frame ends the relay (the sensor is not running).
                let text: String = nanosb_monitor::sanitize_for_display(&text)
                    .chars()
                    .take(500)
                    .collect();
                out.push(
                    RawEvent::new(Source::Sensor, kind::SENSOR_DEAD)
                        .field("source", "proc")
                        .field("reason", "relay error")
                        .field("error", text.as_str()),
                );
                self.end_stream(out);
                self.health.forget("proc");
                self.fail(format!(
                    "{}: relay error \"{text}\"",
                    relay_error_meaning(&text)
                ));
                Reply::Close
            }
            Ok(Frame::Ack) => self.refuse("unexpected ack from the guest".into(), out),
            Ok(Frame::Drain | Frame::Stop) => {
                self.refuse("a host frame from the guest".into(), out)
            }
            Err(e) => self.refuse(format!("{e:?}"), out),
        }
    }

    /// The relay's connection ended.
    fn eof(&mut self, now: Instant, out: &mut Vec<RawEvent>) {
        self.end_stream(out);
        self.health.forget("proc");
        if !self.stopping {
            self.eof_at.get_or_insert(now);
        }
    }

    fn tick(&mut self, now: Instant, out: &mut Vec<RawEvent>) {
        if self.stopping || self.paused_at.is_some() {
            return;
        }
        self.health.tick(now, out);
        if self.health.silent("proc") {
            let limit = if self.running {
                self.timings.gap
            } else {
                self.timings.boot
            };
            let silent = self
                .last_heartbeat
                .map_or(limit, |t| now.saturating_duration_since(t));
            let reason = format!(
                "no heartbeat from the kernel-sensor relay for {:.1} s (limit {} s)",
                silent.as_secs_f64(),
                limit.as_secs()
            );
            self.health.forget("proc");
            self.fail(reason);
        }
        if self.boot_due.is_some_and(|d| now >= d) {
            self.boot_due = None;
            let reason = format!(
                "the kernel-sensor relay did not start within {} s of the VM's start \
                 (no hello and first heartbeat)",
                self.timings.boot.as_secs()
            );
            out.push(
                RawEvent::new(Source::Sensor, kind::COVERAGE_MISSING)
                    .field("source", "proc")
                    .field("reason", reason.as_str()),
            );
            self.fail(reason);
        }
        if let Some(t) = self.eof_at {
            let ago = now.saturating_duration_since(t);
            if ago >= self.timings.eof_grace {
                self.eof_at = None;
                out.push(
                    RawEvent::new(Source::Sensor, kind::SENSOR_DEAD)
                        .field("source", "proc")
                        .field("reason", "relay stream ended while the VM runs"),
                );
                self.fail(format!(
                    "the kernel-sensor relay's stream ended while the VM runs \
                     ({:.1} s ago; grace {} s)",
                    ago.as_secs_f64(),
                    self.timings.eof_grace.as_secs()
                ));
            }
        }
    }
}

/// What a relay Error frame means, by the texts the relay sends
/// (`docs/protocol/activity-relay.md`): `sensor start: …` (the sensor did
/// not load), `late start: …` (init started the workload first),
/// `disk-mode root: …` (the root handoff from boot failed).
#[cfg(unix)]
fn relay_error_meaning(text: &str) -> &'static str {
    if text.starts_with("sensor start:") {
        "the eBPF kernel sensor did not start in the guest"
    } else if text.starts_with("late start:") {
        "the eBPF kernel sensor became ready only after the workload had started"
    } else if text.starts_with("disk-mode root:") {
        "the disk-mode root handoff to the kernel-sensor relay failed"
    } else {
        "the kernel-sensor relay reported an error"
    }
}

/// Whether the VM process `pid` still runs (exited or a zombie: no).
///
/// Fails closed: only a positive answer that the process is gone (no such
/// process, or a zombie) counts as "not running". A probe that itself fails
/// (permission, a short read) counts as "running", so it can never suppress
/// a monitoring failure of a live VM.
#[cfg(target_os = "macos")]
fn vm_process_running(pid: i32) -> bool {
    let mut info: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
    let size = std::mem::size_of::<libc::proc_bsdinfo>() as libc::c_int;
    // SAFETY: `info` is a valid, writable buffer of `size` bytes.
    let n = unsafe {
        libc::proc_pidinfo(
            pid,
            libc::PROC_PIDTBSDINFO,
            0,
            &mut info as *mut _ as *mut libc::c_void,
            size,
        )
    };
    let errno = std::io::Error::last_os_error().raw_os_error().unwrap_or(0);
    bsdinfo_says_running(n, size, errno, info.pbi_status)
}

/// The decision of [`vm_process_running`] on macOS, from `proc_pidinfo`'s
/// return value `n`, the expected `size`, `errno` and the status read.
#[cfg(target_os = "macos")]
fn bsdinfo_says_running(n: libc::c_int, size: libc::c_int, errno: i32, status: u32) -> bool {
    // `SZOMB` from <sys/proc.h>; not exported by the libc crate.
    const SZOMB: u32 = 5;
    if n == size {
        status != SZOMB
    } else {
        // Only "no such process" proves the VM is gone.
        !(n <= 0 && errno == libc::ESRCH)
    }
}

/// Whether the VM process `pid` still runs (exited or a zombie: no).
///
/// Fails closed as on macOS: only a missing `/proc/<pid>` or a `Z`/`X`
/// state counts as "not running"; an unreadable or unparsable stat file
/// counts as "running".
#[cfg(all(unix, not(target_os = "macos")))]
fn vm_process_running(pid: i32) -> bool {
    stat_says_running(std::fs::read_to_string(format!("/proc/{pid}/stat")))
}

/// The decision of [`vm_process_running`] on Linux from the read of
/// `/proc/<pid>/stat`.
#[cfg(all(unix, not(target_os = "macos")))]
fn stat_says_running(read: std::io::Result<String>) -> bool {
    match read {
        Err(e) => {
            !(e.kind() == std::io::ErrorKind::NotFound || e.raw_os_error() == Some(libc::ESRCH))
        }
        // "pid (comm) S ..."; comm may contain spaces/parens.
        Ok(s) => match s
            .rsplit_once(')')
            .and_then(|(_, rest)| rest.trim_start().chars().next())
        {
            Some(c) => c != 'Z' && c != 'X',
            None => true,
        },
    }
}

/// The proc collector thread's ends.
#[cfg(unix)]
struct ProcIo {
    listener: std::os::unix::net::UnixListener,
    handle: RecorderHandle,
    stop: Arc<AtomicBool>,
    vm_pid: Arc<std::sync::atomic::AtomicI32>,
    vm: std::sync::mpsc::Receiver<VmEvent>,
    failure: Arc<std::sync::Mutex<Option<String>>>,
}

/// What one read of the relay's stream gave.
#[cfg(unix)]
#[derive(PartialEq, Eq)]
enum ReadOutcome {
    /// Frames were read (more may follow).
    Data,
    /// Nothing within the read timeout.
    Idle,
    /// The stream ended or is not trusted any more: drop it.
    Closed,
}

/// Read the relay's stream once (100 ms read timeout) and hand its frames
/// to `state`, answering an Ack where `state` asks for one.
#[cfg(unix)]
fn read_stream(
    s: &mut std::os::unix::net::UnixStream,
    decoder: &mut nanosb_protocol::activity_relay::Decoder,
    state: &mut RelayState,
    buf: &mut [u8],
    out: &mut Vec<RawEvent>,
) -> ReadOutcome {
    use nanosb_protocol::activity_relay::{self as wire, Kind};
    use std::io::{Read as _, Write};
    match s.read(buf) {
        Ok(0) => {
            info!("kernel-sensor relay stream ended");
            state.eof(Instant::now(), out);
            ReadOutcome::Closed
        }
        Ok(n) => {
            decoder.push(&buf[..n]);
            loop {
                let f = match decoder.next_frame() {
                    Ok(None) => return ReadOutcome::Data,
                    Ok(Some(f)) => Ok(f),
                    Err(e) => Err(e),
                };
                match state.frame(f, Instant::now(), out) {
                    Reply::Nothing => {}
                    Reply::Ack => {
                        if s.write_all(&wire::encode(Kind::Ack, &[])).is_err() {
                            state.eof(Instant::now(), out);
                            return ReadOutcome::Closed;
                        }
                    }
                    Reply::Close => return ReadOutcome::Closed,
                }
            }
        }
        Err(e)
            if matches!(
                e.kind(),
                std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
            ) =>
        {
            ReadOutcome::Idle
        }
        Err(_) => {
            state.eof(Instant::now(), out);
            ReadOutcome::Closed
        }
    }
}

#[cfg(unix)]
fn run_proc(io: ProcIo, timings: RelayTimings) {
    use nanosb_protocol::activity_relay as wire;
    use std::io::Write;

    let ProcIo {
        listener,
        handle,
        stop,
        vm_pid,
        vm,
        failure,
    } = io;
    let mut state = RelayState::new(timings);
    // A forced stop's Drain request: its deadline and who waits.
    let mut pending_drain: Option<(Instant, std::sync::mpsc::Sender<bool>)> = None;
    let mut stream: Option<std::os::unix::net::UnixStream> = None;
    let mut accepted = false;
    let mut decoder = wire::Decoder::new();
    let mut last_tick = Instant::now();
    // Since when the host has had unread bytes of the relay's stream.
    let mut behind_since: Option<Instant> = None;
    let mut buf = vec![0u8; 64 * 1024];
    let mut out: Vec<RawEvent> = Vec::new();

    loop {
        while let Ok(e) = vm.try_recv() {
            match e {
                VmEvent::Started(at) => state.vm_started(at),
                VmEvent::Stopping => state.vm_stopping(),
                VmEvent::Rebooting => {
                    stream = None;
                    accepted = false;
                    decoder = wire::Decoder::new();
                    state.reboot(&mut out);
                }
                VmEvent::GuestStop(answer) => {
                    let sent = state.hello
                        && state.drain
                        && stream.as_mut().is_some_and(|s| {
                            s.write_all(&wire::encode(wire::Kind::Stop, &[])).is_ok()
                        });
                    let _ = answer.send(sent);
                }
                VmEvent::DrainNow(wait, answer) => {
                    let sent = state.hello
                        && state.drain
                        && !state.drained
                        && stream.as_mut().is_some_and(|s| {
                            s.write_all(&wire::encode(wire::Kind::Drain, &[])).is_ok()
                        });
                    if state.drained || !(state.hello && state.drain) {
                        let _ = answer.send(true);
                    } else if !sent {
                        state.drain_missed(&mut out);
                        let _ = answer.send(false);
                    } else {
                        pending_drain = Some((Instant::now() + wait, answer));
                    }
                }
                VmEvent::GracefulEnded(code, answer) => {
                    if let Some(s) = stream.as_mut() {
                        let start = Instant::now();
                        while !state.drained
                            && start.elapsed() < END_READ
                            && read_stream(s, &mut decoder, &mut state, &mut buf, &mut out)
                                == ReadOutcome::Data
                        {}
                    }
                    let failed = state.graceful_ended(code, &mut out);
                    for e in out.drain(..) {
                        handle.record(e);
                    }
                    if let (Some(f), Ok(mut slot)) = (state.failure(), failure.lock()) {
                        if slot.is_none() {
                            *slot = Some(f.to_owned());
                        }
                    }
                    let _ = answer.send(failed);
                }
                VmEvent::Ended(code, answer) => {
                    // Read what the relay already sent (its final heartbeat)
                    // before deciding.
                    let mut overran = false;
                    if let Some(s) = stream.as_mut() {
                        let start = Instant::now();
                        while read_stream(s, &mut decoder, &mut state, &mut buf, &mut out)
                            == ReadOutcome::Data
                        {
                            if start.elapsed() >= END_READ {
                                overran = !state.drained;
                                break;
                            }
                        }
                    }
                    if overran {
                        state.end_read_overran(&mut out);
                    }
                    let failed = state.ended(code, &mut out);
                    for e in out.drain(..) {
                        handle.record(e);
                    }
                    if let (Some(f), Ok(mut slot)) = (state.failure(), failure.lock()) {
                        if slot.is_none() {
                            *slot = Some(f.to_owned());
                        }
                    }
                    let _ = answer.send(failed);
                }
            }
        }
        // One relay per boot; anyone else dialling the port is refused.
        loop {
            match listener.accept() {
                Ok((s, _)) if !accepted => {
                    let _ = s.set_nonblocking(false);
                    let _ = s.set_read_timeout(Some(Duration::from_millis(100)));
                    stream = Some(s);
                    accepted = true;
                }
                Ok((s, _)) => {
                    drop(s);
                    state.extra_dialler(&mut out);
                }
                Err(_) => break,
            }
        }

        if let Some(s) = stream.as_mut() {
            let close =
                read_stream(s, &mut decoder, &mut state, &mut buf, &mut out) == ReadOutcome::Closed;
            if close {
                stream = None;
            }
        } else {
            std::thread::sleep(Duration::from_millis(50));
        }

        if last_tick.elapsed() >= PROC_TICK {
            let now = Instant::now();
            last_tick = now;
            let pid = vm_pid.load(Ordering::Relaxed);
            // A VM that exited on its own explains the stream's end.
            if pid > 0 && !vm_process_running(pid) {
                state.vm_gone();
            }
            let behind = stream.as_ref().is_some_and(|s| pending_bytes(s) > 0);
            behind_since = behind.then(|| behind_since.unwrap_or(now));
            let suspended = pid > 0 && nanosb_platform::process::is_suspended(pid).unwrap_or(false);
            if gap_clock_stopped(suspended, behind_since, now) {
                state.pause(now);
            } else {
                state.resume(now);
            }
            state.tick(now, &mut out);
        }
        if let Some((deadline, _)) = &pending_drain {
            let done = state.drained;
            if done || Instant::now() >= *deadline {
                if !done {
                    state.drain_missed(&mut out);
                }
                if let Some((_, answer)) = pending_drain.take() {
                    let _ = answer.send(done);
                }
            }
        }
        // Recorded before the failure is visible, so the log explains the
        // stop that follows.
        for e in out.drain(..) {
            handle.record(e);
        }
        if let Some(f) = state.failure() {
            if let Ok(mut slot) = failure.lock() {
                if slot.is_none() {
                    *slot = Some(f.to_owned());
                }
            }
        }
        if stop.load(Ordering::SeqCst) {
            break;
        }
    }
    state.finish(&mut out);
    for e in out {
        handle.record(e);
    }
}

/// Asks for `size` and accepts less: the system limit may be lower.
#[cfg(unix)]
fn set_receive_buffer(s: &std::os::unix::net::UnixDatagram, size: i32) -> std::io::Result<()> {
    use std::os::fd::AsRawFd;
    let mut size = size;
    loop {
        // SAFETY: valid fd, option pointer and length.
        let r = unsafe {
            libc::setsockopt(
                s.as_raw_fd(),
                libc::SOL_SOCKET,
                libc::SO_RCVBUF,
                (&size as *const i32).cast(),
                std::mem::size_of::<i32>() as libc::socklen_t,
            )
        };
        if r == 0 {
            return Ok(());
        }
        if size <= 32 * 1024 {
            return Err(std::io::Error::last_os_error());
        }
        size /= 2;
    }
}

/// A short text view of a sandbox's activity for the TUI: the last `count`
/// events (guest strings sanitised) and the detector's findings, judged
/// against the agent's baseline in `monitor_dir/profiles` when one exists.
pub fn activity_summary(sandbox_dir: &Path, monitor_dir: &Path, count: usize) -> String {
    let dir = sandbox_dir.join("activity");
    let events: Vec<nanosb_monitor::StoredEvent> = match nanosb_monitor::ActivityReader::open(&dir)
    {
        Ok(r) => r.iter_from(0).filter_map(Result::ok).collect(),
        Err(_) => return "No activity recorded for this sandbox.".to_string(),
    };
    let mut out = format!("Activity: {} event(s)\n", events.len());
    for ev in events.iter().skip(events.len().saturating_sub(count)) {
        let fields = serde_json::to_string(&ev.fields).unwrap_or_default();
        out.push_str(&format!(
            "{} #{} {} {}\n",
            ev.ts.format("%H:%M:%S"),
            ev.seq,
            nanosb_monitor::sanitize_for_display(&ev.kind),
            nanosb_monitor::sanitize_for_display(&truncate_chars(&fields, 160)),
        ));
    }
    let baseline = events
        .iter()
        .find(|e| e.kind == "monitor.config")
        .and_then(|e| e.fields.get("agent")?.as_str())
        .and_then(|agent| nanosb_monitor::Profile::path(monitor_dir, agent))
        .and_then(|p| nanosb_monitor::Profile::load(&p).ok().flatten());
    let findings = nanosb_monitor::detect_with(&events, baseline.as_ref());
    if findings.is_empty() {
        out.push_str("No findings.");
    } else {
        out.push_str(&format!(
            "{} finding(s), highest: {}\n",
            findings.len(),
            nanosb_monitor::max_severity(&findings).map_or("none", |s| s.as_str())
        ));
        for f in &findings {
            out.push_str(&format!(
                "[{}] {} #{} {}\n",
                f.severity.as_str(),
                f.rule,
                f.seq,
                nanosb_monitor::sanitize_for_display(&f.summary)
            ));
        }
    }
    out.trim_end().to_string()
}

fn truncate_chars(s: &str, max: usize) -> String {
    match s.char_indices().nth(max) {
        Some((i, _)) => format!("{}…", &s[..i]),
        None => s.to_string(),
    }
}

#[cfg(test)]
mod tests {

    #[test]
    fn activity_summary_lists_recent_events_and_findings() {
        use nanosb_monitor::{ActivityWriter, RawEvent, Redactor, Source, WriterOptions};
        let d = tempfile::tempdir().unwrap();
        let none = super::activity_summary(d.path(), d.path(), 5);
        assert!(none.contains("No activity"), "{none}");
        let r = Redactor::with_random_key();
        let mut w =
            ActivityWriter::open(&d.path().join("activity"), WriterOptions::default()).unwrap();
        for i in 0..4 {
            w.append(r.apply(RawEvent::new(Source::Exec, "exec.request").field("n", i)))
                .unwrap();
        }
        w.append(
            r.apply(
                RawEvent::new(Source::Net, "net.flow.open")
                    .field("dst_ip", "169.254.169.254")
                    .field("name_source", "none")
                    .field("dst_scope", "cloud_metadata")
                    .field("note", "\u{1b}[2Jevil"),
            ),
        )
        .unwrap();
        drop(w);
        let s = super::activity_summary(d.path(), d.path(), 2);
        assert!(s.starts_with("Activity: 5 event(s)"), "{s}");
        assert!(!s.contains("\"n\":1"), "older events are cut: {s}");
        assert!(s.contains("\"n\":3") && s.contains("net.flow.open"), "{s}");
        assert!(!s.contains('\u{1b}'), "escape sequences are sanitised");
        assert!(s.contains("net.cloud_metadata"), "{s}");
    }

    use super::*;
    use nanosb_monitor::{verify, ActivityReader};

    /// The proc layer off. Off Unix also the file layer: this target has
    /// no file tap yet (design 2026-12-21 §6A), so a sandbox with it on
    /// refuses to start (`fs_on_refuses_start_without_a_file_tap`).
    fn no_proc(config: &mut SandboxConfig) {
        let layers = &mut config.monitor.get_or_insert_with(Default::default).layers;
        layers.proc = Some(false);
        if cfg!(not(unix)) {
            layers.fs = Some(false);
        }
    }

    #[cfg(not(unix))]
    #[test]
    fn fs_on_refuses_start_without_a_file_tap() {
        let d = tempfile::tempdir().unwrap();
        let mut config = SandboxConfig::builder().name("t").image("i").build();
        config.network.enabled = false;
        no_proc(&mut config);
        config.monitor.as_mut().unwrap().layers.fs = Some(true);
        let err = match Capture::start_with_policy(d.path(), &config, &d.path().join("no.yml")) {
            Ok(_) => panic!("must refuse"),
            Err(e) => e,
        };
        assert!(
            matches!(
                err,
                StartError::LayerUnavailable {
                    layer: MonitorSource::Fs,
                    ..
                }
            ),
            "{err:?}"
        );
    }

    #[test]
    fn console_is_recorded_redacted_and_the_log_verifies() {
        let d = tempfile::tempdir().unwrap();
        let mut config = SandboxConfig::builder().name("t").image("i").build();
        config
            .env
            .insert("API_TOKEN".into(), "canary-0123456789".into());
        config.command = Some("agent".into());
        config.command_args = vec!["--key".into(), "canary-0123456789".into()];
        config.network.enabled = false;
        no_proc(&mut config);
        let c = Capture::start_with_policy(d.path(), &config, &d.path().join("no-policy.yml"))
            .unwrap()
            .unwrap();
        c.workload_started(&config, Some(1));
        let tap = c.console().unwrap();
        tap.push(0, b"token is canary-0123");
        tap.push(0, b"456789 done\n");
        tap.push(1, b"oops\n");
        drop(tap);
        c.finish(3);

        let dir = d.path().join("activity");
        let mut all = Vec::new();
        for e in std::fs::read_dir(&dir).unwrap() {
            all.extend(std::fs::read(e.unwrap().path()).unwrap());
        }
        let text = String::from_utf8(all).unwrap();
        assert!(!text.contains("canary-0123"), "{text}");
        assert!(text.contains(" done\n") && text.contains("oops"));
        let kinds: Vec<String> = ActivityReader::open(&dir)
            .unwrap()
            .iter_from(0)
            .map(|e| e.unwrap().kind)
            .collect();
        assert_eq!(kinds.first().unwrap(), "monitor.config");
        assert_eq!(kinds.last().unwrap(), "sensor.stop");
        for k in ["exec.request", "pty.chunk", "exec.exit"] {
            assert!(kinds.iter().any(|x| x == k), "{k}");
        }
        assert!(verify(&dir).unwrap().breaks.is_empty());
    }

    #[test]
    fn findings_are_detected_live_with_their_evidence() {
        let d = tempfile::tempdir().unwrap();
        let mut config = SandboxConfig::builder().name("t").image("i").build();
        config.network.enabled = false;
        no_proc(&mut config);
        let c = Capture::start_with_policy(d.path(), &config, &d.path().join("no-policy.yml"))
            .unwrap()
            .unwrap();
        // 60 probes: one rule, so storage stops at the per-rule cap.
        for _ in 0..60 {
            c.handle.record(
                RawEvent::new(Source::Net, "net.flow.open")
                    .field("dst_ip", "169.254.169.254")
                    .field("dst_scope", "cloud_metadata")
                    .field("name_source", "none"),
            );
        }
        let dir = d.path().join("activity");
        let logged = |dir: &Path| {
            std::fs::read_to_string(dir.join("activity.jsonl"))
                .unwrap_or_default()
                .matches("\"detect.finding\"")
                .count()
        };
        let start = Instant::now();
        while logged(&dir) < 1 && start.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(20));
        }
        c.finish(0);

        let text = std::fs::read_to_string(dir.join("findings.jsonl")).unwrap();
        let lines: Vec<serde_json::Value> = text
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        let metadata: Vec<&serde_json::Value> = lines
            .iter()
            .filter(|l| l["finding"]["rule"] == "net.cloud_metadata")
            .collect();
        assert_eq!(metadata.len() as u64, FINDINGS_PER_RULE, "{text}");
        let first = metadata[0];
        assert_eq!(first["finding"]["severity"], "high");
        let trigger = first["finding"]["seq"].as_u64().unwrap();
        assert_eq!(
            first["events"][0]["seq"].as_u64(),
            Some(trigger),
            "evidence copied"
        );
        assert_eq!(first["events"][0]["kind"], "net.flow.open");
        let tally = lines.last().unwrap();
        assert!(
            tally["suppressed"]["net.cloud_metadata"].as_u64().unwrap() >= 10,
            "{tally}"
        );
        // The finding is in the tamper-evident log too, and detect.finding
        // events are never re-detected.
        let events: Vec<_> = ActivityReader::open(&dir)
            .unwrap()
            .iter_from(0)
            .map(Result::unwrap)
            .collect();
        let found = events.iter().find(|e| e.kind == "detect.finding").unwrap();
        assert_eq!(found.fields["rule"], "net.cloud_metadata");
        assert_eq!(found.fields["trigger_seq"].as_u64(), Some(trigger));
        assert!(nanosb_monitor::detect(&events)
            .iter()
            .all(|f| !f.rule.starts_with("detect")));
        assert!(verify(&dir).unwrap().breaks.is_empty());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(dir.join("findings.jsonl"))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o077, 0, "findings.jsonl is private");
        }
    }

    #[test]
    fn agent_type_from_image() {
        assert_eq!(
            agent_type("ghcr.io/nanosandboxai/nanosandbox/opencode:latest"),
            "opencode"
        );
        assert_eq!(agent_type("claude@sha256:abc"), "claude");
        assert_eq!(agent_type("codex"), "codex");
        assert_eq!(agent_type(""), "unknown");
    }

    #[test]
    fn run_header_carries_agent_and_run_id() {
        let d = tempfile::tempdir().unwrap();
        let mut config = SandboxConfig::builder()
            .name("box")
            .image("ghcr.io/x/opencode:latest")
            .build();
        config.network.enabled = false;
        no_proc(&mut config);
        config.labels.insert("model".into(), "deepseek".into());
        let c = Capture::start_with_policy(d.path(), &config, &d.path().join("no-policy.yml"))
            .unwrap()
            .unwrap();
        c.finish(0);
        let dir = d.path().join("activity");
        let first = ActivityReader::open(&dir)
            .unwrap()
            .iter_from(0)
            .next()
            .unwrap()
            .unwrap();
        assert_eq!(first.kind, "monitor.config");
        assert_eq!(first.fields["agent"], "opencode");
        assert_eq!(first.fields["front_door"], "local");
        assert!(first.fields["run_id"].as_str().unwrap().starts_with("box:"));
        assert_eq!(first.fields["labels"]["model"], "deepseek");
    }

    fn policy(dir: &Path, body: &str) -> PathBuf {
        let p = dir.join("policy.yml");
        std::fs::write(&p, body).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o600)).unwrap();
        }
        p
    }

    #[test]
    fn host_policy_no_longer_refuses_opting_out() {
        let d = tempfile::tempdir().unwrap();
        let p = policy(d.path(), "enabled: true\n");
        let mut config = SandboxConfig::builder().name("t").image("i").build();
        config.monitor = Some(runtime::config::MonitorConfig {
            enabled: false,
            ..Default::default()
        });
        assert!(Capture::start_with_policy(d.path(), &config, &p)
            .unwrap()
            .is_none());
    }

    #[test]
    fn host_policy_adds_required_sources_and_host_patterns() {
        let d = tempfile::tempdir().unwrap();
        let mut config = SandboxConfig::builder().name("t").image("i").build();
        config.network.enabled = false;
        no_proc(&mut config);
        // The old policy `require` is ignored: it no longer refuses the start.
        let p = policy(d.path(), "require: [proc]\n");
        assert!(Capture::start_with_policy(d.path(), &config, &p).is_ok());
        // Host patterns redact even what no secret seeding knew about.
        let p = policy(d.path(), "redact_patterns: ['internal-[0-9]{6}']\n");
        let c = Capture::start_with_policy(d.path(), &config, &p)
            .unwrap()
            .unwrap();
        let tap = c.console().unwrap();
        tap.push(0, b"host internal-424242 reached\n");
        drop(tap);
        c.finish(0);
        let log = std::fs::read_to_string(d.path().join("activity/pty-console.log")).unwrap();
        assert!(!log.contains("internal-424242"), "{log}");
        let first = ActivityReader::open(&d.path().join("activity"))
            .unwrap()
            .iter_from(0)
            .next()
            .unwrap()
            .unwrap();
        assert_eq!(first.fields["policy"], "host");
    }

    #[test]
    fn a_broken_policy_is_an_error_not_ignored() {
        let d = tempfile::tempdir().unwrap();
        let p = policy(d.path(), "enabeld: true\n");
        let config = SandboxConfig::builder().name("t").image("i").build();
        assert!(Capture::start_with_policy(d.path(), &config, &p).is_err());
    }

    #[test]
    fn secrets_in_staged_agent_state_are_redacted() {
        let d = tempfile::tempdir().unwrap();
        let state = d.path().join("state/.config/opencode");
        std::fs::create_dir_all(&state).unwrap();
        std::fs::write(
            state.join("auth.json"),
            r#"{"openrouter":{"type":"api","key":"or-KKKK0000LLLL1111"}}"#,
        )
        .unwrap();
        let mut config = SandboxConfig::builder().name("t").image("i").build();
        config.network.enabled = false;
        no_proc(&mut config);
        let c = Capture::start_with_policy(d.path(), &config, &d.path().join("no-policy.yml"))
            .unwrap()
            .unwrap();
        let tap = c.console().unwrap();
        tap.push(0, b"using key or-KKKK0000LLLL1111 now\n");
        drop(tap);
        c.finish(0);
        let log = std::fs::read_to_string(d.path().join("activity/pty-console.log")).unwrap();
        assert!(!log.contains("or-KKKK0000LLLL1111"), "{log}");
        assert!(log.contains("[REDACTED:"), "{log}");
    }

    #[cfg(unix)]
    #[test]
    fn fs_share_tags_map_to_guest_paths() {
        use runtime::config::{ExtraMount, Mount, MountType};
        let mut config = SandboxConfig::builder().name("t").image("i").build();
        let mount = |p: &str, t: MountType| Mount {
            host_path: "/h".into(),
            container_path: p.into(),
            readonly: false,
            mount_type: t,
            ..serde_json::from_value(serde_json::json!({"host_path":"/h","container_path":"/x"}))
                .unwrap()
        };
        config.mounts = vec![
            mount("/work", MountType::VirtioFs),
            mount("/scratch", MountType::Tmpfs),
            Mount {
                disk_image: Some("raw".into()),
                ..mount("/data", MountType::Bind)
            },
            mount("/cache", MountType::Bind),
        ];
        config.extra_mounts = vec![ExtraMount {
            tag: "agent".into(),
            host_path: "/h/agent".into(),
            target: "/agent".into(),
            readonly: false,
        }];
        let m = fs_mounts(&config);
        assert_eq!(m["/dev/root"], "/");
        assert_eq!(m["mount0"], "/work");
        assert_eq!(
            m["mount1"], "/cache",
            "tmpfs and disk-image mounts take no virtiofs tag"
        );
        assert_eq!(m["agent"], "/agent");
    }

    /// Fake vsock peer and helpers for the proc collector (relay hello v2).
    #[cfg(unix)]
    mod relay {
        use super::*;
        use ksensor_common::{self as abi, kind, op, put_str, Record};
        use nanosb_protocol::activity_relay::{self as wire, Hello, Kind, SensorStatus};
        use std::io::{Read, Write};
        use std::os::unix::net::UnixStream;

        pub const QUICK: RelayTimings = RelayTimings {
            gap: Duration::from_secs(60),
            boot: Duration::from_secs(60),
            eof_grace: Duration::from_millis(300),
        };

        pub struct Rig {
            pub dir: tempfile::TempDir,
            pub recorder: Recorder,
            pub handle: RecorderHandle,
            pub collector: ProcCollector,
        }

        pub fn rig(timings: RelayTimings) -> Rig {
            let dir = tempfile::tempdir().unwrap();
            let (recorder, handle) = Recorder::start(
                ActivityWriter::open(&dir.path().join("activity"), WriterOptions::default())
                    .unwrap(),
                Arc::new(Redactor::with_random_key()),
                RecorderOptions::default(),
            );
            let collector = ProcCollector::start_with(dir.path(), handle.clone(), timings).unwrap();
            Rig {
                dir,
                recorder,
                handle,
                collector,
            }
        }

        impl Rig {
            pub fn connect(&self) -> UnixStream {
                let s = UnixStream::connect(self.dir.path().join("monitor.sock")).unwrap();
                s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
                s
            }

            /// Waits until the collector reports a failure (or 5 s pass).
            pub fn wait_failure(&self) -> Option<String> {
                let start = Instant::now();
                while start.elapsed() < Duration::from_secs(5) {
                    if let Some(f) = self.collector.failure() {
                        return Some(f);
                    }
                    std::thread::sleep(Duration::from_millis(20));
                }
                None
            }

            /// Stops the collector, closes the log, returns its events.
            pub fn finish(self) -> Vec<nanosb_monitor::StoredEvent> {
                self.collector.stop();
                drop(self.handle);
                self.recorder.shutdown().unwrap();
                let evs = events(self.dir.path());
                assert!(verify(&self.dir.path().join("activity"))
                    .unwrap()
                    .breaks
                    .is_empty());
                evs
            }
        }

        pub fn hello(s: &mut UnixStream, h: &Hello) {
            s.write_all(&wire::encode(Kind::Hello, &serde_json::to_vec(h).unwrap()))
                .unwrap();
        }

        /// Sends a v2 hello and reads the Ack.
        pub fn open(s: &mut UnixStream) {
            hello(s, &Hello::sensor("aarch64", 50, abi::ABI_VERSION));
            let mut ack = [0u8; 5];
            s.read_exact(&mut ack).unwrap();
            assert_eq!(ack[0], Kind::Ack as u8);
        }

        /// Whether the host closed the connection (EOF, no further bytes).
        /// A close with our bytes still unread reads as a reset on Linux
        /// (the reset once, then EOF) and as EOF on macOS.
        pub fn closed(s: &mut UnixStream) -> bool {
            let mut b = [0u8; 16];
            let end = |r: std::io::Result<usize>| match r {
                Ok(0) => true,
                Err(e) => e.kind() == std::io::ErrorKind::ConnectionReset,
                Ok(_) => false,
            };
            match s.read(&mut b) {
                Ok(n) if n > 0 => end(s.read(&mut b)),
                r => end(r),
            }
        }

        pub fn beat(frame: u64, lost: u64) -> Vec<u8> {
            wire::sensor_heartbeat(
                frame,
                &SensorStatus {
                    lost,
                    ringbuf_bytes: 8 << 20,
                    programs: 120,
                    last: false,
                },
            )
        }

        fn comm(c: &str) -> [u8; abi::COMM_LEN] {
            let mut b = [0u8; abi::COMM_LEN];
            put_str(&mut b, c.as_bytes());
            b
        }

        fn hdr(k: u16, tgid: u32) -> abi::RecordHeader {
            abi::RecordHeader {
                kind: k,
                flags: 0,
                pid: tgid,
                tgid,
                ppid: 1,
                uid: 1000,
                euid: 1000,
                ktime_ns: 5,
                result: 0,
            }
        }

        pub fn exec_record(frame: u64, tgid: u32, exe: &str, argv: &[&str]) -> Vec<u8> {
            let mut r = abi::Exec::zeroed();
            r.hdr = hdr(kind::EXEC, tgid);
            r.op = op::EXECVE;
            r.comm = comm(exe.rsplit('/').next().unwrap());
            r.exe_len = put_str(&mut r.exe, exe.as_bytes()).0;
            r.cwd_len = put_str(&mut r.cwd, b"/").0;
            let mut packed = Vec::new();
            for a in argv {
                packed.extend_from_slice(a.as_bytes());
                packed.push(0);
            }
            r.argv_len = put_str(&mut r.argv, &packed).0;
            r.argc = argv.len() as u16;
            wire::sensor_record(frame, kind::EXEC, r.as_bytes())
        }

        pub fn write_record(frame: u64, tgid: u32, path: &str) -> Vec<u8> {
            let mut r = abi::FileChange::zeroed();
            r.hdr = hdr(kind::FILE_CHANGE, tgid);
            r.op = op::OPENAT;
            r.comm = comm("sh");
            r.path_len = put_str(&mut r.path, path.as_bytes()).0;
            wire::sensor_record(frame, kind::FILE_CHANGE, r.as_bytes())
        }

        /// A running process standing in for the VM: this test process.
        pub fn me() -> i32 {
            std::process::id() as i32
        }

        pub fn kinds(evs: &[nanosb_monitor::StoredEvent]) -> Vec<&str> {
            evs.iter().map(|e| e.kind.as_str()).collect()
        }
    }

    #[cfg(unix)]
    #[test]
    fn proc_collector_turns_records_into_events() {
        use relay::*;
        use std::io::Write;
        let r = rig(QUICK);
        r.collector.vm_started(Some(me()));
        let mut s = r.connect();
        open(&mut s);
        // Records may come before the first heartbeat.
        s.write_all(&exec_record(1, 200, "/bin/ls", &["ls", "-la"]))
            .unwrap();
        s.write_all(&beat(2, 0)).unwrap();
        s.write_all(&write_record(3, 200, "/tmp/x")).unwrap();
        s.write_all(&beat(4, 3)).unwrap();
        // The relay's own records are dropped.
        s.write_all(&exec_record(5, 50, "/bin/relay", &["relay"]))
            .unwrap();
        s.write_all(&beat(6, 3)).unwrap();
        std::thread::sleep(Duration::from_millis(500));
        r.collector.vm_stopping();
        drop(s); // the VM goes down: expected, not a death
        std::thread::sleep(Duration::from_millis(600));
        assert_eq!(r.collector.failure(), None);
        let evs = r.finish();
        let find = |k: &str| evs.iter().find(|e| e.kind == k);
        let exec = find("proc.exec").expect("proc.exec");
        assert_eq!(exec.fields["argv"], serde_json::json!(["ls", "-la"]));
        assert_eq!(exec.fields["exe"], "/bin/ls");
        assert_eq!(exec.origin, nanosb_monitor::Origin::Guest);
        assert_eq!(
            evs.iter().filter(|e| e.kind == "proc.exec").count(),
            1,
            "relay's own exec dropped"
        );
        let write = find("fs.local.write").expect("fs.local.write");
        assert_eq!(write.fields["paths"], serde_json::json!(["/tmp/x"]));
        assert_eq!(write.fields["exe"], "/bin/ls");
        let start = evs
            .iter()
            .find(|e| e.kind == "sensor.start" && e.fields["source"] == "proc")
            .expect("sensor.start at the first heartbeat");
        assert_eq!(start.fields["programs"], 120);
        let lost: Vec<_> = evs.iter().filter(|e| e.kind == "sensor.lost").collect();
        assert_eq!(lost.len(), 1, "one increase");
        assert_eq!(lost[0].fields["count"], 3);
        assert_eq!(lost[0].fields["reason"], "kernel");
        assert!(find("sensor.spoof").is_none(), "{:?}", kinds(&evs));
        assert!(find("sensor.dead").is_none(), "{:?}", kinds(&evs));
        assert!(find("sensor.gap").is_none(), "{:?}", kinds(&evs));
    }

    #[cfg(unix)]
    #[test]
    fn proc_collector_refuses_v1_hello() {
        use relay::*;
        use std::io::Write;
        let r = rig(QUICK);
        let mut s = r.connect();
        hello(
            &mut s,
            &nanosb_protocol::activity_relay::Hello {
                v: 1,
                arch: "x86_64".into(),
                pid: Some(50),
                abi: None,
                drain: false,
            },
        );
        // Whatever follows is never read.
        let _ = s.write_all(&exec_record(1, 200, "/bin/ls", &["ls"]));
        assert!(closed(&mut s), "no ack: the connection is closed");
        let failure = r.wait_failure().expect("a refused relay stops the sandbox");
        assert!(failure.contains("hello"), "{failure}");
        let evs = r.finish();
        let spoof = evs
            .iter()
            .find(|e| e.kind == "sensor.spoof")
            .expect("sensor.spoof");
        assert_eq!(spoof.fields["source"], "proc");
        assert!(
            spoof.fields["reason"]
                .as_str()
                .unwrap()
                .contains("version 1"),
            "{spoof:?}"
        );
        assert!(
            !evs.iter().any(|e| e.kind.starts_with("proc.")
                || e.kind.starts_with("fs.")
                || (e.kind == "sensor.start" && e.fields["source"] == "proc")),
            "{:?}",
            kinds(&evs)
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_host_behind_the_stream_stops_the_heartbeat_clock_for_a_while() {
        let now = Instant::now();
        assert!(!gap_clock_stopped(false, None, now));
        assert!(gap_clock_stopped(true, None, now), "a suspended VM");
        assert!(gap_clock_stopped(
            false,
            Some(now - Duration::from_secs(5)),
            now
        ));
        assert!(
            !gap_clock_stopped(false, Some(now - HOST_BEHIND_MAX), now),
            "not for longer than HOST_BEHIND_MAX"
        );
        // Bytes the host has not read yet are seen.
        let (a, b) = std::os::unix::net::UnixStream::pair().unwrap();
        assert_eq!(pending_bytes(&b), 0);
        std::io::Write::write_all(&mut &a, b"heartbeat").unwrap();
        assert_eq!(pending_bytes(&b), 9);
    }

    #[cfg(unix)]
    #[test]
    fn proc_collector_refuses_a_second_hello() {
        use relay::*;
        use std::io::Write;
        let r = rig(QUICK);
        let mut s = r.connect();
        open(&mut s);
        s.write_all(&beat(1, 0)).unwrap();
        hello(
            &mut s,
            &nanosb_protocol::activity_relay::Hello::sensor("x86_64", 51, 1),
        );
        let _ = s.write_all(&exec_record(2, 200, "/bin/ls", &["ls"]));
        assert!(closed(&mut s));
        let failure = r.wait_failure().expect("stop requested");
        assert!(failure.contains("second hello"), "{failure}");
        let evs = r.finish();
        assert!(evs.iter().any(|e| e.kind == "sensor.spoof"
            && e.fields["reason"]
                .as_str()
                .unwrap()
                .contains("second hello")));
        assert!(
            !evs.iter().any(|e| e.kind == "proc.exec"),
            "nothing after it"
        );
    }

    #[cfg(unix)]
    #[test]
    fn error_frame_requests_a_stop_with_the_message() {
        use nanosb_protocol::activity_relay::{encode, Kind};
        use relay::*;
        use std::io::Write;
        for (text, says) in [
            ("sensor start: BTF: no such file", "did not start"),
            (
                "late start: init stopped waiting (10 s)",
                "after the workload",
            ),
            (
                "disk-mode root: boot did not connect within 30 s",
                "root handoff",
            ),
            ("something new\u{1b}[2J", "reported an error"),
        ] {
            let r = rig(QUICK);
            r.collector.vm_started(Some(me()));
            let mut s = r.connect();
            open(&mut s);
            s.write_all(&encode(Kind::Error, text.as_bytes())).unwrap();
            let failure = r.wait_failure().expect("an Error frame stops the sandbox");
            assert!(failure.contains(says), "{failure}");
            assert!(failure.contains(&text[..10]), "{failure}");
            assert!(!failure.contains('\u{1b}'), "guest text is sanitised");
            let err = StartError::LayerUnavailable {
                layer: MonitorSource::Proc,
                reason: failure,
            };
            assert!(err
                .to_string()
                .starts_with("monitoring layer 'proc' is on but cannot run: "));
            let evs = r.finish();
            let dead = evs
                .iter()
                .find(|e| e.kind == "sensor.dead")
                .expect("recorded before the stop");
            assert_eq!(dead.fields["source"], "proc");
            assert!(dead.fields["error"]
                .as_str()
                .unwrap()
                .starts_with(&text[..10]));
        }
    }

    #[cfg(unix)]
    #[test]
    fn sensor_dead_on_disconnect() {
        use relay::*;
        use std::io::Write;
        let r = rig(QUICK);
        r.collector.vm_started(Some(me()));
        let mut s = r.connect();
        open(&mut s);
        s.write_all(&beat(1, 0)).unwrap();
        drop(s); // the relay dies while the VM runs
        let failure = r.wait_failure().expect("EOF stops the sandbox");
        assert!(failure.contains("ended"), "{failure}");
        let evs = r.finish();
        assert!(evs
            .iter()
            .any(|e| e.kind == "sensor.dead" && e.fields["source"] == "proc"));
    }

    /// The VM ended on its own with `code`: whether the collector counts it
    /// as a monitoring failure.
    #[cfg(unix)]
    fn ended(c: &ProcCollector, code: i32) -> bool {
        let (tx, rx) = std::sync::mpsc::channel();
        c.send(VmEvent::Ended(code, tx));
        rx.recv_timeout(Duration::from_secs(5)).expect("answered")
    }

    #[cfg(unix)]
    fn drain_hello(s: &mut std::os::unix::net::UnixStream) {
        use std::io::Read;
        relay::hello(
            s,
            &nanosb_protocol::activity_relay::Hello::sensor(
                "aarch64",
                50,
                ksensor_common::ABI_VERSION,
            )
            .with_drain(true),
        );
        let mut ack = [0u8; 5];
        s.read_exact(&mut ack).unwrap();
    }

    #[cfg(unix)]
    fn final_beat(frame: u64) -> Vec<u8> {
        nanosb_protocol::activity_relay::sensor_heartbeat(
            frame,
            &nanosb_protocol::activity_relay::SensorStatus {
                lost: 0,
                ringbuf_bytes: 8 << 20,
                programs: 120,
                last: true,
            },
        )
    }

    /// The guest init stopped the VM (exit code `MONITOR_STOP_EXIT`) after
    /// the relay ran: the VM's end does not excuse the relay's, and the
    /// cause is recorded even though the supervisor is already stopping.
    #[cfg(unix)]
    #[test]
    fn init_stop_after_the_relay_ran_is_sensor_dead() {
        use relay::*;
        use std::io::Write;
        let r = rig(QUICK);
        r.collector.vm_started(Some(me()));
        let mut s = r.connect();
        drain_hello(&mut s);
        s.write_all(&beat(1, 0)).unwrap();
        std::thread::sleep(Duration::from_millis(300));
        drop(s); // the relay exits; init stops the VM at once
        r.collector.vm_stopping();
        std::thread::sleep(Duration::from_millis(400));
        assert_eq!(r.collector.failure(), None, "a stop explains the EOF");
        assert!(ended(&r.collector, runtime::MONITOR_STOP_EXIT));
        let failure = r.collector.failure().expect("init's stop is a failure");
        assert!(failure.contains("relay exited"), "{failure}");
        let evs = r.finish();
        let dead: Vec<_> = evs.iter().filter(|e| e.kind == "sensor.dead").collect();
        assert_eq!(dead.len(), 1, "{dead:?}");
        assert_eq!(dead[0].fields["source"], "proc");
    }

    /// Init stopped the VM before the relay was ready: coverage.missing,
    /// and the first recorded cause (here a relay Error frame) stands.
    #[cfg(unix)]
    #[test]
    fn init_stop_before_ready_is_coverage_missing_and_a_first_cause_stands() {
        use relay::*;
        let r = rig(QUICK);
        r.collector.vm_started(Some(me()));
        r.collector.vm_stopping();
        assert!(ended(&r.collector, runtime::MONITOR_STOP_EXIT));
        let failure = r.collector.failure().expect("init's stop is a failure");
        assert!(failure.contains("did not become ready"), "{failure}");
        let evs = r.finish();
        assert!(evs
            .iter()
            .any(|e| e.kind == "coverage.missing" && e.fields["source"] == "proc"));
        assert!(!evs.iter().any(|e| e.kind == "sensor.dead"));

        use std::io::Write;
        let r = rig(QUICK);
        r.collector.vm_started(Some(me()));
        let mut s = r.connect();
        drain_hello(&mut s);
        s.write_all(&nanosb_protocol::activity_relay::encode(
            nanosb_protocol::activity_relay::Kind::Error,
            b"sensor start: KOFF unresolved",
        ))
        .unwrap();
        let first = r.wait_failure().expect("Error frame");
        assert!(ended(&r.collector, runtime::MONITOR_STOP_EXIT));
        assert_eq!(r.collector.failure().as_deref(), Some(first.as_str()));
        let evs = r.finish();
        assert_eq!(
            evs.iter().filter(|e| e.kind == "sensor.dead").count(),
            1,
            "recorded once"
        );
        assert!(!evs.iter().any(|e| e.kind == "coverage.missing"));
    }

    /// The relay's final heartbeat (init's end-of-workload drain) is acked,
    /// and then the VM's exit code is the workload's own, 122 included: no
    /// sensor.dead, no failure.
    #[cfg(unix)]
    #[test]
    fn a_drained_run_keeps_the_workloads_exit_code_even_122() {
        use relay::*;
        use std::io::{Read, Write};
        let r = rig(QUICK);
        r.collector.vm_started(Some(me()));
        let mut s = r.connect();
        drain_hello(&mut s);
        s.write_all(&beat(1, 0)).unwrap();
        s.write_all(&exec_record(2, 300, "/bin/true", &["true"]))
            .unwrap();
        s.write_all(&final_beat(3)).unwrap();
        let mut ack = [0u8; 5];
        s.read_exact(&mut ack).unwrap();
        assert_eq!(
            ack[0],
            nanosb_protocol::activity_relay::Kind::Ack as u8,
            "the final heartbeat is acked"
        );
        drop(s);
        assert!(!ended(&r.collector, runtime::MONITOR_STOP_EXIT));
        assert_eq!(r.collector.failure(), None);
        let evs = r.finish();
        assert!(evs.iter().any(|e| e.kind == "proc.exec"));
        assert!(!evs
            .iter()
            .any(|e| e.kind == "sensor.dead" || e.kind == "coverage.missing"));
    }

    /// A relay that announced the drain, then a VM that ended on its own
    /// without the final heartbeat (e.g. a reboot(2) from the workload): a
    /// failure, whatever the exit code. The final heartbeat may still be in
    /// the socket when the VM's end is reported: it is read first.
    #[cfg(unix)]
    #[test]
    fn a_vm_end_without_the_final_drain_is_a_failure() {
        use relay::*;
        use std::io::Write;
        let r = rig(QUICK);
        r.collector.vm_started(Some(me()));
        let mut s = r.connect();
        drain_hello(&mut s);
        s.write_all(&beat(1, 0)).unwrap();
        std::thread::sleep(Duration::from_millis(300));
        assert!(ended(&r.collector, 0));
        let f = r.collector.failure().expect("no final drain");
        assert!(f.contains("final drain"), "{f}");
        drop(s);
        let evs = r.finish();
        assert!(evs
            .iter()
            .any(|e| e.kind == "sensor.dead" && e.fields["exit_code"] == 0));

        // The final heartbeat written just before the VM's end is seen.
        let r = rig(QUICK);
        r.collector.vm_started(Some(me()));
        let mut s = r.connect();
        drain_hello(&mut s);
        s.write_all(&beat(1, 0)).unwrap();
        s.write_all(&final_beat(2)).unwrap();
        assert!(!ended(&r.collector, 0));
        drop(s);
        r.finish();
    }

    /// A forced stop's Drain: the host writes the frame and waits for the
    /// final heartbeat; without one within the wait, an explicit
    /// sensor.gap. A graceful stop's Stop frame reaches the relay.
    #[cfg(unix)]
    #[test]
    fn host_stops_ask_the_relay_to_drain_or_stop() {
        use relay::*;
        use std::io::{Read, Write};
        let read_kind = |s: &mut std::os::unix::net::UnixStream| {
            let mut h = [0u8; 5];
            s.read_exact(&mut h).unwrap();
            h[0]
        };
        let r = rig(QUICK);
        r.collector.vm_started(Some(me()));
        let mut s = r.connect();
        drain_hello(&mut s);
        s.write_all(&beat(1, 0)).unwrap();
        // Stop: the frame arrives.
        let (tx, rx) = std::sync::mpsc::channel();
        r.collector.send(VmEvent::GuestStop(tx));
        assert!(rx.recv_timeout(Duration::from_secs(2)).unwrap());
        assert_eq!(
            read_kind(&mut s),
            nanosb_protocol::activity_relay::Kind::Stop as u8
        );
        // Drain answered by a final heartbeat in time.
        let (tx, rx) = std::sync::mpsc::channel();
        r.collector
            .send(VmEvent::DrainNow(Duration::from_secs(2), tx));
        assert_eq!(
            read_kind(&mut s),
            nanosb_protocol::activity_relay::Kind::Drain as u8
        );
        s.write_all(&final_beat(2)).unwrap();
        assert!(rx.recv_timeout(Duration::from_secs(3)).unwrap(), "drained");
        drop(s);
        let evs = r.finish();
        assert!(!evs.iter().any(|e| e.kind == "sensor.gap"));

        // Drain without an answer: sensor.gap, not a failure.
        let r = rig(QUICK);
        r.collector.vm_started(Some(me()));
        let mut s = r.connect();
        drain_hello(&mut s);
        s.write_all(&beat(1, 0)).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        r.collector
            .send(VmEvent::DrainNow(Duration::from_millis(300), tx));
        assert!(
            !rx.recv_timeout(Duration::from_secs(3)).unwrap(),
            "not drained"
        );
        assert_eq!(r.collector.failure(), None);
        drop(s);
        let evs = r.finish();
        assert!(evs.iter().any(|e| e.kind == "sensor.gap"
            && e.fields["reason"] == "stopped by the host before the final drain"));
    }

    /// A graceful stop's end is monitored only with the final heartbeat:
    /// without it (a reboot on SIGTERM, init's own 122) it is sensor.dead.
    #[cfg(unix)]
    #[test]
    fn a_graceful_stop_needs_the_final_heartbeat() {
        use relay::*;
        use std::io::Write;
        let graceful = |c: &ProcCollector, code: i32| {
            let (tx, rx) = std::sync::mpsc::channel();
            c.send(VmEvent::GracefulEnded(code, tx));
            rx.recv_timeout(Duration::from_secs(5)).unwrap()
        };
        for (code, says) in [
            (0, "without the final drain"),
            (
                runtime::MONITOR_STOP_EXIT,
                "guest init stopped the VM during a graceful stop",
            ),
        ] {
            let r = rig(QUICK);
            r.collector.vm_started(Some(me()));
            let mut s = r.connect();
            drain_hello(&mut s);
            s.write_all(&beat(1, 0)).unwrap();
            std::thread::sleep(Duration::from_millis(200));
            r.collector.vm_stopping();
            drop(s);
            assert!(graceful(&r.collector, code));
            let f = r.collector.failure().expect("a failure");
            assert!(f.contains(says), "{f}");
            let evs = r.finish();
            assert!(evs
                .iter()
                .any(|e| e.kind == "sensor.dead" && e.fields["exit_code"] == code as i64));
        }
        // With the final heartbeat: fine.
        let r = rig(QUICK);
        r.collector.vm_started(Some(me()));
        let mut s = r.connect();
        drain_hello(&mut s);
        s.write_all(&beat(1, 0)).unwrap();
        s.write_all(&final_beat(2)).unwrap();
        r.collector.vm_stopping();
        assert!(!graceful(&r.collector, 143));
        drop(s);
        r.finish();
    }

    /// A collector that does not answer after a VM's end (here: its thread
    /// has ended) fails closed and leaves the cause in the activity log.
    #[cfg(unix)]
    #[test]
    fn an_unanswered_end_is_recorded_as_a_gap() {
        use relay::*;
        for (graceful, code, reason) in [
            (true, 143, NO_ANSWER_AFTER_GRACEFUL_STOP),
            (false, 0, NO_ANSWER_AT_END),
        ] {
            let r = rig(QUICK);
            r.collector.vm_started(Some(me()));
            let mut s = r.connect();
            drain_hello(&mut s);
            // The collector's thread ends: nobody answers any more.
            r.collector.stop.store(true, Ordering::SeqCst);
            let start = Instant::now();
            while !r.collector.thread.is_finished() {
                assert!(start.elapsed() < Duration::from_secs(5), "collector ended");
                std::thread::sleep(Duration::from_millis(10));
            }
            assert_eq!(r.collector.failure(), None);
            let failed = r.collector.ask_end(
                &r.handle,
                |tx| {
                    if graceful {
                        VmEvent::GracefulEnded(code, tx)
                    } else {
                        VmEvent::Ended(code, tx)
                    }
                },
                code,
                Duration::from_millis(200),
                reason,
            );
            assert!(failed, "no answer fails closed");
            assert_eq!(r.collector.failure().as_deref(), Some(reason));
            // A second unanswered question records nothing more.
            assert!(r.collector.ask_end(
                &r.handle,
                |tx| VmEvent::GracefulEnded(code, tx),
                code,
                Duration::from_millis(50),
                "another cause",
            ));
            drop(s);
            let evs = r.finish();
            let gaps: Vec<_> = evs
                .iter()
                .filter(|e| e.kind == "sensor.gap" && e.fields["reason"] == reason)
                .collect();
            assert_eq!(gaps.len(), 1, "{evs:?}");
            assert_eq!(gaps[0].fields["source"], "proc");
            assert_eq!(gaps[0].fields["exit_code"], code as i64);
            assert!(!evs
                .iter()
                .any(|e| e.fields.get("reason").is_some_and(|r| r == "another cause")));
        }
    }

    /// The guest may not send the host's frames.
    #[cfg(unix)]
    #[test]
    fn host_frames_from_the_guest_are_refused() {
        use relay::*;
        use std::io::Write;
        let r = rig(QUICK);
        r.collector.vm_started(Some(me()));
        let mut s = r.connect();
        drain_hello(&mut s);
        s.write_all(&nanosb_protocol::activity_relay::encode(
            nanosb_protocol::activity_relay::Kind::Drain,
            &[],
        ))
        .unwrap();
        let f = r.wait_failure().expect("refused");
        assert!(f.contains("host frame from the guest"), "{f}");
        drop(s);
        r.finish();
    }

    /// A relay started by an older init announces no drain: the VM's own
    /// end explains the relay's, as before.
    #[cfg(unix)]
    #[test]
    fn an_older_init_without_drain_keeps_the_vms_own_end() {
        use relay::*;
        use std::io::Write;
        let r = rig(QUICK);
        r.collector.vm_started(Some(me()));
        let mut s = r.connect();
        open(&mut s);
        s.write_all(&beat(1, 0)).unwrap();
        std::thread::sleep(Duration::from_millis(300));
        assert!(!ended(&r.collector, 0));
        assert_eq!(r.collector.failure(), None);
        drop(s);
        r.finish();
    }

    #[cfg(unix)]
    #[test]
    fn a_reboot_accepts_the_new_boots_relay() {
        use relay::*;
        use std::io::Write;
        let r = rig(QUICK);
        r.collector.vm_started(Some(me()));
        let mut s = r.connect();
        open(&mut s);
        s.write_all(&beat(1, 0)).unwrap();
        r.collector.vm_stopping();
        drop(s);
        std::thread::sleep(Duration::from_millis(500));
        r.collector.vm_rebooting();
        std::thread::sleep(Duration::from_millis(300));
        let mut s = r.connect();
        open(&mut s);
        r.collector.vm_started(Some(me()));
        s.write_all(&beat(1, 0)).unwrap();
        s.write_all(&exec_record(2, 300, "/bin/true", &["true"]))
            .unwrap();
        std::thread::sleep(Duration::from_millis(500));
        assert_eq!(r.collector.failure(), None);
        r.collector.vm_stopping();
        drop(s);
        let evs = r.finish();
        assert!(evs.iter().any(|e| e.kind == "proc.exec"));
        assert!(!evs
            .iter()
            .any(|e| e.kind == "sensor.dead" || e.kind == "sensor.spoof"));
    }

    #[cfg(unix)]
    #[test]
    fn socket_is_removed_on_stop() {
        let r = relay::rig(relay::QUICK);
        let sock = r.dir.path().join("monitor.sock");
        assert!(sock.exists());
        r.collector.stop();
        assert!(!sock.exists());
    }

    // State-machine tests: time is injected, nothing sleeps.

    #[cfg(unix)]
    fn state() -> RelayState {
        RelayState::new(RELAY_TIMINGS)
    }

    #[cfg(unix)]
    fn hello_v2() -> nanosb_protocol::activity_relay::Frame {
        nanosb_protocol::activity_relay::Frame::Hello(
            nanosb_protocol::activity_relay::Hello::sensor(
                "aarch64",
                50,
                nanosb_monitor::ksensor::ABI_VERSION,
            ),
        )
    }

    #[cfg(unix)]
    fn heartbeat(frame: u64, lost: u64) -> nanosb_protocol::activity_relay::Frame {
        nanosb_protocol::activity_relay::Frame::SensorHeartbeat {
            frame,
            status: nanosb_protocol::activity_relay::SensorStatus {
                lost,
                ringbuf_bytes: 8 << 20,
                programs: 120,
                last: false,
            },
        }
    }

    #[cfg(unix)]
    fn out_kinds(out: &mut Vec<RawEvent>) -> Vec<String> {
        out.drain(..).map(|e| e.kind().to_owned()).collect()
    }

    #[cfg(unix)]
    #[test]
    fn the_boot_deadline_is_thirty_seconds_after_the_vm_start() {
        assert_eq!(RELAY_TIMINGS.boot, Duration::from_secs(30));
        let t0 = Instant::now();
        let s = |x: u64| t0 + Duration::from_secs(x);
        // No hello at all.
        let (mut st, mut out) = (state(), Vec::new());
        st.tick(s(100), &mut out);
        assert!(st.failure().is_none(), "no deadline before the VM starts");
        st.vm_started(s(100));
        st.tick(s(129), &mut out);
        assert!(st.failure().is_none());
        st.tick(s(131), &mut out);
        let f = st.failure().expect("no hello by the deadline");
        assert!(f.contains("30 s"), "{f}");
        assert_eq!(out_kinds(&mut out), ["coverage.missing"]);
        // A hello but no heartbeat.
        let (mut st, mut out) = (state(), Vec::new());
        st.vm_started(s(0));
        assert_eq!(st.frame(Ok(hello_v2()), s(1), &mut out), Reply::Ack);
        st.tick(s(31), &mut out);
        assert!(
            st.failure().is_some(),
            "a hello alone is not a running sensor"
        );
        // Hello and a heartbeat in time.
        let (mut st, mut out) = (state(), Vec::new());
        st.vm_started(s(0));
        st.frame(Ok(hello_v2()), s(1), &mut out);
        st.frame(Ok(heartbeat(1, 0)), s(2), &mut out);
        for (n, t) in (3..=31).step_by(2).enumerate() {
            st.frame(Ok(heartbeat(n as u64 + 2, 0)), s(t), &mut out);
            st.tick(s(t), &mut out);
        }
        assert!(st.failure().is_none());
        // Paused time does not count.
        let (mut st, mut out) = (state(), Vec::new());
        st.vm_started(s(0));
        st.pause(s(10));
        st.tick(s(100), &mut out);
        st.resume(s(110));
        st.tick(s(125), &mut out);
        assert!(st.failure().is_none(), "20 s of running time");
        st.tick(s(131), &mut out);
        assert!(st.failure().is_some());
    }

    #[cfg(unix)]
    #[test]
    fn a_heartbeat_gap_stops_the_sandbox() {
        assert_eq!(RELAY_TIMINGS.gap, Duration::from_secs(6));
        let t0 = Instant::now();
        let s = |x: u64| t0 + Duration::from_secs(x);
        let (mut st, mut out) = (state(), Vec::new());
        st.vm_started(s(0));
        st.frame(Ok(hello_v2()), s(1), &mut out);
        st.frame(Ok(heartbeat(1, 0)), s(2), &mut out);
        out.clear();
        st.tick(s(8), &mut out);
        assert!(st.failure().is_none(), "6 s is the limit");
        st.tick(s(9), &mut out);
        let f = st.failure().expect("three missed heartbeats");
        assert!(f.contains("6 s"), "{f}");
        assert_eq!(out_kinds(&mut out), ["sensor.gap"], "recorded first");
        // A paused VM sends no heartbeats and is not stopped for it.
        let (mut st, mut out) = (state(), Vec::new());
        st.vm_started(s(0));
        st.frame(Ok(hello_v2()), s(1), &mut out);
        st.frame(Ok(heartbeat(1, 0)), s(2), &mut out);
        st.pause(s(3));
        st.tick(s(60), &mut out);
        st.resume(s(61));
        st.tick(s(64), &mut out);
        assert!(st.failure().is_none());
        // Nor is one that is being stopped.
        st.vm_stopping();
        st.tick(s(200), &mut out);
        assert!(st.failure().is_none());
    }

    #[cfg(unix)]
    #[test]
    fn lost_from_heartbeat_becomes_sensor_lost() {
        let t0 = Instant::now();
        let (mut st, mut out) = (state(), Vec::new());
        st.frame(Ok(hello_v2()), t0, &mut out);
        st.frame(Ok(heartbeat(1, 0)), t0, &mut out);
        out.clear();
        st.frame(Ok(heartbeat(2, 4)), t0, &mut out);
        st.frame(Ok(heartbeat(3, 4)), t0, &mut out);
        st.frame(Ok(heartbeat(4, 9)), t0, &mut out);
        let r = Redactor::with_random_key();
        let counts: Vec<_> = out
            .drain(..)
            .filter(|e| e.kind() == "sensor.lost")
            .map(|e| r.apply(e).inner().fields()["count"].as_u64().unwrap())
            .collect();
        assert_eq!(counts, [4, 5]);
    }

    #[cfg(unix)]
    #[test]
    fn eof_while_the_vm_runs_is_a_dead_sensor_after_the_grace() {
        let t0 = Instant::now();
        let ms = |x: u64| t0 + Duration::from_millis(x);
        let (mut st, mut out) = (state(), Vec::new());
        st.vm_started(ms(0));
        st.frame(Ok(hello_v2()), ms(1), &mut out);
        st.frame(Ok(heartbeat(1, 0)), ms(2), &mut out);
        out.clear();
        st.eof(ms(1000), &mut out);
        st.tick(ms(5900), &mut out);
        assert!(
            st.failure().is_none(),
            "the supervisor may still stop the VM"
        );
        st.tick(ms(6100), &mut out);
        assert!(st.failure().is_some());
        assert_eq!(out_kinds(&mut out), ["sensor.dead"]);
        // The VM stopping within the grace: no death.
        let (mut st, mut out) = (state(), Vec::new());
        st.vm_started(ms(0));
        st.frame(Ok(hello_v2()), ms(1), &mut out);
        st.frame(Ok(heartbeat(1, 0)), ms(2), &mut out);
        st.eof(ms(1000), &mut out);
        st.vm_stopping();
        st.tick(ms(60_000), &mut out);
        assert!(st.failure().is_none());
    }

    #[cfg(unix)]
    #[test]
    fn programs_detaching_stops_the_sandbox() {
        let t0 = Instant::now();
        let (mut st, mut out) = (state(), Vec::new());
        st.frame(Ok(hello_v2()), t0, &mut out);
        st.frame(Ok(heartbeat(1, 0)), t0, &mut out);
        st.frame(
            Ok(nanosb_protocol::activity_relay::Frame::SensorHeartbeat {
                frame: 2,
                status: nanosb_protocol::activity_relay::SensorStatus {
                    lost: 0,
                    ringbuf_bytes: 8 << 20,
                    programs: 119,
                    last: false,
                },
            }),
            t0,
            &mut out,
        );
        let f = st.failure().expect("fewer programs attached");
        assert!(f.contains("119"), "{f}");
    }

    #[cfg(unix)]
    fn record_frame(frame: u64) -> nanosb_protocol::activity_relay::Frame {
        // The contents do not matter here (an unknown kind is a spoof
        // event, not a failure): only the frame's place in the stream.
        nanosb_protocol::activity_relay::Frame::SensorRecord {
            frame,
            record_type: 99,
            bytes: vec![0; 8],
        }
    }

    #[cfg(unix)]
    #[test]
    fn records_without_heartbeats_are_a_heartbeat_gap() {
        let t0 = Instant::now();
        let ms = |x: u64| t0 + Duration::from_millis(x);
        let (mut st, mut out) = (state(), Vec::new());
        st.vm_started(ms(0));
        st.frame(Ok(hello_v2()), ms(1), &mut out);
        st.frame(Ok(heartbeat(1, 0)), ms(2), &mut out);
        out.clear();
        // Records every 100 ms for 10 s, no heartbeat.
        let mut failed_at = None;
        for i in 0..100u64 {
            let t = 100 + i * 100;
            assert_eq!(
                st.frame(Ok(record_frame(i + 2)), ms(t), &mut out),
                Reply::Nothing
            );
            if i % 2 == 0 {
                st.tick(ms(t), &mut out);
            }
            if failed_at.is_none() && st.failure().is_some() {
                failed_at = Some(t);
            }
        }
        let t = failed_at.expect("records do not keep a silent relay alive");
        assert!((6000..=6300).contains(&t), "failed at {t} ms");
        let f = st.failure().unwrap();
        assert!(f.contains("no heartbeat") && f.contains("limit 6 s"), "{f}");
        assert!(out.iter().any(|e| e.kind() == "sensor.gap"));
    }

    #[cfg(unix)]
    #[test]
    fn a_frame_sequence_gap_is_a_spoof_and_stops() {
        let t0 = Instant::now();
        for frames in [[1u64, 3], [1, 1], [2, 3]] {
            let (mut st, mut out) = (state(), Vec::new());
            st.frame(Ok(hello_v2()), t0, &mut out);
            let a = st.frame(Ok(heartbeat(frames[0], 0)), t0, &mut out);
            let b = st.frame(Ok(record_frame(frames[1])), t0, &mut out);
            assert!(
                a == Reply::Close || b == Reply::Close,
                "{frames:?}: the stream is closed"
            );
            let f = st.failure().expect("stops");
            assert!(f.contains("was due"), "{f}");
            assert!(out.iter().any(|e| e.kind() == "sensor.spoof"));
        }
        // In order: nothing.
        let (mut st, mut out) = (state(), Vec::new());
        st.frame(Ok(hello_v2()), t0, &mut out);
        st.frame(Ok(record_frame(1)), t0, &mut out);
        st.frame(Ok(heartbeat(2, 0)), t0, &mut out);
        st.frame(Ok(record_frame(3)), t0, &mut out);
        assert!(st.failure().is_none());
    }

    #[cfg(unix)]
    #[test]
    fn an_extra_dialler_on_the_relay_port_stops_the_sandbox() {
        use relay::*;
        use std::io::{Read, Write};
        let r = rig(QUICK);
        r.collector.vm_started(Some(me()));
        // Whoever dialled first is accepted (here the real relay).
        let mut s = r.connect();
        open(&mut s);
        s.write_all(&beat(1, 0)).unwrap();
        let mut intruders: Vec<_> = (0..3).map(|_| r.connect()).collect();
        for i in &mut intruders {
            let mut b = [0u8; 1];
            assert_eq!(i.read(&mut b).unwrap_or(0), 0, "closed, no ack");
        }
        let f = r
            .wait_failure()
            .expect("an extra dialler stops the sandbox");
        assert!(f.contains("another process connected"), "{f}");
        r.collector.vm_stopping();
        drop(s);
        let evs = r.finish();
        let spoofs: Vec<u64> = evs
            .iter()
            .filter(|e| e.kind == "sensor.spoof")
            .map(|e| e.fields["connections"].as_u64().unwrap())
            .collect();
        assert_eq!(spoofs, [1, 2], "the first at once, the rest at the end");
    }

    #[cfg(unix)]
    #[test]
    fn a_vm_that_exited_explains_the_relays_end() {
        use relay::*;
        use std::io::Write;
        // Exited and reaped, and exited but not reaped (a zombie).
        let mut reaped = std::process::Command::new("true").spawn().unwrap();
        reaped.wait().unwrap();
        let zombie = std::process::Command::new("true").spawn().unwrap();
        std::thread::sleep(Duration::from_millis(200));
        assert!(vm_process_running(me()));
        for pid in [reaped.id(), zombie.id()] {
            assert!(!vm_process_running(pid as i32), "{pid}");
            let r = rig(QUICK);
            r.collector.vm_started(Some(pid as i32));
            let mut s = r.connect();
            open(&mut s);
            s.write_all(&beat(1, 0)).unwrap();
            drop(s);
            std::thread::sleep(Duration::from_millis(1200));
            assert_eq!(r.collector.failure(), None, "pid {pid}");
            let evs = r.finish();
            assert!(!evs.iter().any(|e| e.kind == "sensor.dead"));
        }
        drop(zombie);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_failed_vm_liveness_probe_counts_as_running() {
        let size = 100;
        // A full read decides by the status: a zombie (SZOMB = 5) is gone.
        assert!(bsdinfo_says_running(size, size, 0, 2));
        assert!(!bsdinfo_says_running(size, size, 0, 5));
        // No such process: gone.
        assert!(!bsdinfo_says_running(0, size, libc::ESRCH, 0));
        // The probe failed (permission, short read): never "gone".
        assert!(bsdinfo_says_running(0, size, libc::EPERM, 0));
        assert!(bsdinfo_says_running(-1, size, libc::EINVAL, 0));
        assert!(bsdinfo_says_running(size - 8, size, 0, 0));
        assert!(bsdinfo_says_running(size - 8, size, libc::ESRCH, 5));
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    #[test]
    fn a_failed_vm_liveness_probe_counts_as_running() {
        use std::io::{Error, ErrorKind};
        assert!(stat_says_running(Ok("12 (krun vm) S 1 2".into())));
        assert!(stat_says_running(Ok("12 (a) b) R 1".into())));
        assert!(!stat_says_running(Ok("12 (vm) Z 1".into())));
        assert!(!stat_says_running(Ok("12 (vm) X 1".into())));
        assert!(!stat_says_running(Err(Error::from(ErrorKind::NotFound))));
        assert!(!stat_says_running(Err(Error::from_raw_os_error(
            libc::ESRCH
        ))));
        // The probe failed: never "gone".
        assert!(stat_says_running(Err(Error::from_raw_os_error(
            libc::EACCES
        ))));
        assert!(stat_says_running(Err(Error::from(ErrorKind::InvalidData))));
        assert!(stat_says_running(Ok("garbage".into())));
        assert!(stat_says_running(Ok(String::new())));
    }

    #[cfg(unix)]
    #[test]
    fn a_vm_that_exited_is_not_stopped_for_silence_or_a_missing_relay() {
        let t0 = Instant::now();
        let s = |x: u64| t0 + Duration::from_secs(x);
        let (mut st, mut out) = (state(), Vec::new());
        st.vm_started(s(0));
        st.frame(Ok(hello_v2()), s(1), &mut out);
        st.frame(Ok(heartbeat(1, 0)), s(2), &mut out);
        st.vm_gone();
        st.eof(s(3), &mut out);
        st.tick(s(60), &mut out);
        assert!(st.failure().is_none());
        let (mut st, mut out) = (state(), Vec::new());
        st.vm_started(s(0));
        st.vm_gone();
        st.tick(s(60), &mut out);
        assert!(
            st.failure().is_none(),
            "no boot deadline for a VM that is gone"
        );
    }

    #[cfg(unix)]
    #[test]
    fn exec_channel_through_the_proxy_is_recorded_and_finish_returns() {
        use std::io::{Read, Write};
        use std::os::unix::net::{UnixListener, UnixStream};
        let d = tempfile::tempdir().unwrap();
        let mut config = SandboxConfig::builder().name("t").image("i").build();
        config.network.enabled = false;
        no_proc(&mut config);
        let mut c = Capture::start_with_policy(d.path(), &config, &d.path().join("no-policy.yml"))
            .unwrap()
            .unwrap();
        let (public, raw) = (d.path().join("exec.sock"), d.path().join("exec-raw.sock"));
        // Guest stand-in: answer one v1 request with started + exit.
        let l = UnixListener::bind(&raw).unwrap();
        let agent = std::thread::spawn(move || {
            let (mut s, _) = l.accept().unwrap();
            let mut len = [0u8; 4];
            s.read_exact(&mut len).unwrap();
            let mut body = vec![0u8; u32::from_le_bytes(len) as usize];
            s.read_exact(&mut body).unwrap();
            for f in [
                r#"{"type":"started","pid":5}"#,
                r#"{"type":"exit","code":0}"#,
            ] {
                s.write_all(&(f.len() as u32).to_le_bytes()).unwrap();
                s.write_all(f.as_bytes()).unwrap();
            }
        });
        let proxy = c.start_exec_proxy(&public, &raw).unwrap().unwrap();
        let mut client = UnixStream::connect(&public).unwrap();
        let req = br#"{"command":"curl","args":["https://example.com"]}"#;
        client.write_all(&(req.len() as u32).to_le_bytes()).unwrap();
        client.write_all(req).unwrap();
        let mut sink = Vec::new();
        let _ = client.read_to_end(&mut sink);
        agent.join().unwrap();
        proxy.stop();
        let t = std::time::Instant::now();
        c.finish(0);
        assert!(
            t.elapsed() < std::time::Duration::from_secs(6),
            "finish hung"
        );
        let kinds: Vec<String> = ActivityReader::open(&d.path().join("activity"))
            .unwrap()
            .iter_from(0)
            .map(|e| e.unwrap().kind)
            .collect();
        for k in [
            "exec.request",
            "exec.started",
            "exec.exit",
            "exec.session.close",
        ] {
            assert!(kinds.iter().any(|x| x == k), "{k} missing in {kinds:?}");
        }
        assert!(kinds.iter().any(|x| x == "sensor.start"));
    }

    #[test]
    fn disabled_monitoring_writes_nothing() {
        let d = tempfile::tempdir().unwrap();
        let mut config = SandboxConfig::builder().name("t").image("i").build();
        config.monitor = Some(runtime::config::MonitorConfig {
            enabled: false,
            ..Default::default()
        });
        assert!(
            Capture::start_with_policy(d.path(), &config, &d.path().join("no-policy.yml"))
                .unwrap()
                .is_none()
        );
        assert!(!d.path().join("activity").exists());
    }

    #[test]
    fn require_is_ignored() {
        let d = tempfile::tempdir().unwrap();
        let mut config = SandboxConfig::builder().name("t").image("i").build();
        config.network.enabled = false;
        config.monitor = Some(runtime::config::MonitorConfig {
            require: vec![MonitorSource::Proc],
            layers: runtime::config::MonitorLayers {
                proc: Some(false),
                ..Default::default()
            },
            ..Default::default()
        });
        no_proc(&mut config);
        assert!(
            Capture::start_with_policy(d.path(), &config, &d.path().join("no-policy.yml")).is_ok()
        );
    }

    fn events(dir: &Path) -> Vec<nanosb_monitor::StoredEvent> {
        ActivityReader::open(&dir.join("activity"))
            .unwrap()
            .iter_from(0)
            .map(Result::unwrap)
            .collect()
    }

    fn with_layers(f: impl FnOnce(&mut runtime::config::MonitorLayers)) -> SandboxConfig {
        let mut config = SandboxConfig::builder().name("t").image("i").build();
        config.network.enabled = false;
        no_proc(&mut config);
        f(&mut config.monitor.as_mut().unwrap().layers);
        config
    }

    #[test]
    fn layer_off_starts_no_collector() {
        for layer in ["net", "fs", "console", "pty", "exec"] {
            let d = tempfile::tempdir().unwrap();
            let mut config = with_layers(|l| match layer {
                "net" => l.net = Some(false),
                "fs" => l.fs = Some(false),
                "console" => l.console = Some(false),
                "pty" => l.pty = Some(false),
                _ => l.exec = Some(false),
            });
            // Networking on, so `net` is a real layer and not "not applicable"
            // (where there is a network tap: off Unix a sandbox with the net
            // layer on refuses to start, design §6A).
            config.network.enabled = cfg!(unix);
            let c = Capture::start_with_policy(d.path(), &config, &d.path().join("no.yml"))
                .unwrap()
                .unwrap();
            c.workload_started(&config, Some(1));
            assert_eq!(c.console().is_some(), layer != "console", "{layer}");
            c.finish(0);
            let evs = events(d.path());
            let cfg = evs.iter().find(|e| e.kind == "monitor.config").unwrap();
            assert_eq!(cfg.fields["layers"][layer], false, "{layer}");
            assert_eq!(cfg.fields["layers"]["proc"], false);
            let has = |src: &str| {
                evs.iter().any(|e| {
                    e.fields.get("source").and_then(|v| v.as_str()) == Some(src)
                        && (e.kind == "sensor.start" || e.kind == "coverage.missing")
                })
            };
            match layer {
                "net" | "fs" => assert!(!has(layer), "{layer} collector must not start"),
                "exec" => assert!(
                    !evs.iter().any(|e| e.kind.starts_with("exec.")),
                    "no exec events when exec is off"
                ),
                _ => {}
            }
            // Never reports a layer the user turned off as missing coverage.
            assert!(!evs
                .iter()
                .any(|e| e.kind == "coverage.missing" && e.fields["source"] == layer));
        }
    }

    #[test]
    fn proc_on_without_sensor_refuses_start() {
        let d = tempfile::tempdir().unwrap();
        let mut config = SandboxConfig::builder().name("t").image("i").build();
        config.network.enabled = false;
        let err = match Capture::start_with_policy(d.path(), &config, &d.path().join("no.yml")) {
            Ok(_) => panic!("must refuse"),
            Err(e) => e,
        };
        assert!(matches!(
            err,
            StartError::LayerUnavailable {
                layer: MonitorSource::Proc,
                ..
            }
        ));
        let text = err.to_string();
        assert_eq!(
            text,
            "monitoring layer 'proc' is on but cannot run: the guest firmware has no eBPF sensor \
             (libkrunfw.activity-ebpf missing); update the runtime; \
             turn it off with monitor.layers.proc: false"
        );
    }

    #[cfg(unix)]
    #[test]
    fn exec_proxy_failure_refuses_when_exec_or_pty_is_on() {
        for (exec, pty, layer) in [
            (true, false, MonitorSource::Exec),
            (false, true, MonitorSource::Pty),
        ] {
            let d = tempfile::tempdir().unwrap();
            let config = with_layers(|l| {
                l.exec = Some(exec);
                l.pty = Some(pty);
            });
            let mut c = Capture::start_with_policy(d.path(), &config, &d.path().join("no.yml"))
                .unwrap()
                .unwrap();
            let bad = d.path().join("missing-dir/exec.sock");
            let err = match c.start_exec_proxy(&bad, &d.path().join("raw.sock")) {
                Ok(_) => panic!("must refuse"),
                Err(e) => e,
            };
            assert!(
                matches!(&err, StartError::LayerUnavailable { layer: l, .. } if *l == layer),
                "{err}"
            );
            c.abort();
        }
        // Both off: nothing is promised, the start goes on without a proxy.
        let d = tempfile::tempdir().unwrap();
        let config = with_layers(|l| {
            l.exec = Some(false);
            l.pty = Some(false);
        });
        let mut c = Capture::start_with_policy(d.path(), &config, &d.path().join("no.yml"))
            .unwrap()
            .unwrap();
        let bad = d.path().join("missing-dir/exec.sock");
        assert!(c
            .start_exec_proxy(&bad, &d.path().join("raw.sock"))
            .unwrap()
            .is_none());
        c.abort();
    }

    #[cfg(unix)]
    #[test]
    fn console_start_failure_is_reported_as_the_console_layer() {
        let d = tempfile::tempdir().unwrap();
        let config = with_layers(|_| {});
        // The log directory is a file, so the console log cannot be opened.
        let mut c = Capture::start_with_policy(d.path(), &config, &d.path().join("no.yml"))
            .unwrap()
            .unwrap();
        c.dir = d.path().join("not-a-dir");
        std::fs::write(&c.dir, b"x").unwrap();
        let err = c
            .start_collectors(d.path(), &config, &|s| s == MonitorSource::Console)
            .unwrap_err();
        assert!(
            matches!(
                err,
                StartError::LayerUnavailable {
                    layer: MonitorSource::Console,
                    ..
                }
            ),
            "{err}"
        );
        c.abort();
    }

    #[test]
    fn proc_off_starts() {
        let d = tempfile::tempdir().unwrap();
        let config = with_layers(|_| {});
        let c = Capture::start_with_policy(d.path(), &config, &d.path().join("no.yml"))
            .unwrap()
            .unwrap();
        c.finish(0);
        assert!(!events(d.path())
            .iter()
            .any(|e| e.kind == "coverage.missing" && e.fields["source"] == "proc"));
    }

    #[test]
    fn console_recorded_without_pty() {
        let d = tempfile::tempdir().unwrap();
        let config = with_layers(|l| l.pty = Some(false));
        let c = Capture::start_with_policy(d.path(), &config, &d.path().join("no.yml"))
            .unwrap()
            .unwrap();
        let tap = c
            .console()
            .expect("console follows layers.console, not pty");
        tap.push(0, b"hello console\n");
        drop(tap);
        c.finish(0);
        let log = std::fs::read_to_string(d.path().join("activity/pty-console.log")).unwrap();
        assert!(log.contains("hello console"), "{log}");
    }
}
