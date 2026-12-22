//! Records what a sandbox does, as seen from the host.
//!
//! Sources: the workload's command and exit, its console output, and its network
//! traffic (from libkrun's frame tap). Nothing here may slow or stop a sandbox:
//! queues are bounded, full queues drop and count, and a failure to record is
//! logged and reported as missing coverage.
//!
//! Not visible from here: processes the workload starts inside the VM, and its
//! file access. Both are reported as `coverage.missing`.

use nanosb_monitor::{
    kind, net::FlowTracker, ActivityWriter, Detector, MonitorPolicy, PatternScope, Profile,
    PtyLogWriter, RawEvent, Recorder, RecorderHandle, RecorderOptions, Redactor, Source,
    WriterOptions, DEFAULT_PTY_SESSION_BYTES,
};
use runtime::config::{FrontDoor, MonitorSource, SandboxConfig};
use std::net::Ipv4Addr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{sync_channel, RecvTimeoutError, SyncSender};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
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
    /// Guest kernel sensor (audit relay), when the firmware has the overlay.
    #[cfg(unix)]
    proc: Option<ProcCollector>,
    /// Virtiofs file activity from the VMM (design §6.5).
    #[cfg(unix)]
    fs: Option<FsCollector>,
    /// Activity directory, and whether terminal output is recorded there.
    dir: PathBuf,
    /// Layers that were on: `pty` records terminal output, `exec` records
    /// `exec.*` events (also the workload's own request and exit).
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

const NO_EBPF_SENSOR: &str =
    "the guest firmware has no eBPF sensor (libkrunfw.activity-ebpf missing); update the runtime";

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
        if on(MonitorSource::Proc) && !kernel_sensor_available() {
            return Err(unavailable(MonitorSource::Proc, NO_EBPF_SENSOR));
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
                let root_run =
                    config.run_as_root || config.docker.as_ref().is_some_and(|d| d.enabled);
                self.proc = Some(
                    ProcCollector::start(sandbox_dir, handle.clone(), root_run)
                        .map_err(|e| unavailable(MonitorSource::Proc, e.to_string()))?,
                );
            }
            #[cfg(not(unix))]
            return Err(unavailable(MonitorSource::Proc, NO_EBPF_SENSOR));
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

    pub fn console(&self) -> Option<ConsoleTap> {
        self.console.as_ref().map(|(tap, _)| tap.clone())
    }

    pub fn workload_started(&self, config: &SandboxConfig, pid: Option<i32>) {
        if !self.exec_layer {
            // Keep the pid for the kernel sensor, but record nothing.
            #[cfg(unix)]
            if let (Some(p), Some(pid)) = (&self.proc, pid) {
                p.vm_pid.store(pid, Ordering::Relaxed);
            }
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
            #[cfg(unix)]
            if let Some(p) = &self.proc {
                p.vm_pid.store(pid, Ordering::Relaxed);
            }
        }
        self.handle.record(e);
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
            let mut recent: std::collections::VecDeque<(u64, serde_json::Value)> =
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
                let Ok(value) = serde_json::from_str::<serde_json::Value>(&line) else {
                    continue;
                };
                let Ok(ev) = serde_json::from_value::<nanosb_monitor::StoredEvent>(value.clone())
                else {
                    continue;
                };
                let findings = detector.feed(&ev);
                if recent.len() == EVIDENCE_RING {
                    recent.pop_front();
                }
                recent.push_back((ev.seq, value));
                for f in findings {
                    let n = per_rule.entry(f.rule).or_default();
                    *n += 1;
                    if *n > FINDINGS_PER_RULE {
                        continue;
                    }
                    let events: Vec<&serde_json::Value> = recent
                        .iter()
                        .filter(|(s, _)| *s == f.seq || f.evidence.contains(s))
                        .map(|(_, v)| v)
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

/// Whether the installed firmware has the guest kernel sensor. Tests never
/// look at the host's firmware, so they do not depend on the machine they run
/// on; the collector itself is tested directly.
#[cfg(not(test))]
fn kernel_sensor_available() -> bool {
    #[cfg(unix)]
    {
        runtime::firmware::kernel_sensor_supported()
    }
    #[cfg(not(unix))]
    {
        false
    }
}

#[cfg(test)]
fn kernel_sensor_available() -> bool {
    false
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

/// The guest audit relay's stream (design §6.7): one authenticated
/// connection per boot on `monitor.sock`, records into `proc.*` events.
#[cfg(unix)]
struct ProcCollector {
    socket: PathBuf,
    stop: Arc<AtomicBool>,
    vm_pid: Arc<std::sync::atomic::AtomicI32>,
    thread: JoinHandle<()>,
}

/// The proc collector's timers.
#[cfg(unix)]
#[derive(Clone, Copy)]
struct RelayTimings {
    /// Heartbeat silence that opens a `sensor.gap` (three missed heartbeats).
    gap: Duration,
    /// A relay that has not connected this long after start is missing.
    connect_deadline: Duration,
    /// How long a stream end may precede the supervisor's stop before it
    /// counts as the relay dying.
    eof_grace: Duration,
}

#[cfg(unix)]
const RELAY_TIMINGS: RelayTimings = RelayTimings {
    gap: Duration::from_secs(6),
    connect_deadline: Duration::from_secs(30),
    eof_grace: Duration::from_secs(5),
};

#[cfg(unix)]
impl ProcCollector {
    fn start(sandbox_dir: &Path, handle: RecorderHandle, root_run: bool) -> anyhow::Result<Self> {
        Self::start_with(sandbox_dir, handle, root_run, RELAY_TIMINGS)
    }

    fn start_with(
        sandbox_dir: &Path,
        handle: RecorderHandle,
        root_run: bool,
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
        let (s, v) = (stop.clone(), vm_pid.clone());
        let thread = std::thread::Builder::new()
            .name("activity-proc".into())
            .spawn(move || run_proc(listener, handle, s, v, root_run, timings))?;
        Ok(Self {
            socket,
            stop,
            vm_pid,
            thread,
        })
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

#[cfg(unix)]
fn run_proc(
    listener: std::os::unix::net::UnixListener,
    handle: RecorderHandle,
    stop: Arc<AtomicBool>,
    vm_pid: Arc<std::sync::atomic::AtomicI32>,
    root_run: bool,
    timings: RelayTimings,
) {
    use nanosb_monitor::audit::AuditParser;
    use nanosb_monitor::Health;
    use nanosb_protocol::activity_relay::{self as wire, Frame, Kind};
    use std::io::{Read, Write};

    let started_at = Instant::now();
    let mut stream: Option<std::os::unix::net::UnixStream> = None;
    let mut accepted = false;
    let mut reported_missing = false;
    let mut spoofed = 0u64;
    let mut last_spoof = Instant::now();
    let mut health = Health::default();
    let mut parser: Option<AuditParser> = None;
    let mut decoder = wire::Decoder::new();
    let mut eof_at: Option<Instant> = None;
    let mut dead = false;
    let mut last_lost = 0u32;
    let mut unlocked_reported = false;
    let mut last_tick = Instant::now();
    let mut buf = vec![0u8; 64 * 1024];
    let mut out: Vec<RawEvent> = Vec::new();

    loop {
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
                    spoofed += 1;
                }
                Err(_) => break,
            }
        }
        if spoofed > 0 && last_spoof.elapsed() >= Duration::from_secs(10) {
            out.push(
                RawEvent::new(Source::Sensor, kind::SENSOR_SPOOF)
                    .field("source", "proc")
                    .field("connections", spoofed),
            );
            spoofed = 0;
            last_spoof = Instant::now();
        }
        if !accepted && !reported_missing && started_at.elapsed() >= timings.connect_deadline {
            missing(&handle, "proc", "the guest audit relay did not connect");
            reported_missing = true;
        }

        let mut ended = false;
        if let Some(s) = stream.as_mut() {
            match s.read(&mut buf) {
                Ok(0) => ended = true,
                Ok(n) => {
                    decoder.push(&buf[..n]);
                    loop {
                        let now = std::time::Instant::now();
                        match decoder.next_frame() {
                            Ok(None) => break,
                            Ok(Some(Frame::Hello(h))) if parser.is_none() => {
                                parser = Some(AuditParser::new(
                                    AuditParser::arch_from_name(&h.arch),
                                    h.pid.map(u64::from),
                                    root_run,
                                ));
                                let _ = s.write_all(&wire::encode(Kind::Ack, &[]));
                                health.watch("proc", timings.gap, now);
                                started(&handle, "proc");
                            }
                            Ok(Some(Frame::Record {
                                frame,
                                audit_type,
                                text,
                            })) => {
                                health.beat("proc", Some(frame), now, &mut out);
                                if let Some(p) = parser.as_mut() {
                                    p.push(audit_type, &text, &mut out);
                                }
                            }
                            Ok(Some(Frame::Heartbeat { frame, status })) => {
                                health.beat("proc", Some(frame), now, &mut out);
                                if status.lost > last_lost {
                                    out.push(
                                        RawEvent::new(Source::Sensor, kind::SENSOR_LOST)
                                            .field("source", "proc")
                                            .field("reason", "kernel")
                                            .field("count", status.lost - last_lost),
                                    );
                                    last_lost = status.lost;
                                }
                                if status.enabled != 2 && !unlocked_reported {
                                    out.push(
                                        RawEvent::new(Source::Sensor, kind::SENSOR_GAP)
                                            .field("source", "proc")
                                            .field("reason", "audit not locked")
                                            .field("enabled", status.enabled),
                                    );
                                    unlocked_reported = true;
                                }
                            }
                            Ok(Some(Frame::Error(msg))) => {
                                missing(&handle, "proc", &format!("relay setup: {msg}"));
                            }
                            Ok(Some(_)) => {}
                            Err(e) => {
                                // A stream that breaks framing is not trusted.
                                out.push(
                                    RawEvent::new(Source::Sensor, kind::SENSOR_SPOOF)
                                        .field("source", "proc")
                                        .field("reason", format!("{e:?}")),
                                );
                                ended = true;
                                break;
                            }
                        }
                    }
                }
                Err(e)
                    if matches!(
                        e.kind(),
                        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                    ) => {}
                Err(_) => ended = true,
            }
        } else {
            std::thread::sleep(Duration::from_millis(50));
        }
        if ended {
            stream = None;
            if let Some(p) = parser.as_mut() {
                p.flush(&mut out);
            }
            eof_at.get_or_insert_with(Instant::now);
        }

        if last_tick.elapsed() >= TICK {
            let now = Instant::now();
            last_tick = now;
            let pid = vm_pid.load(Ordering::Relaxed);
            if pid > 0 && nanosb_platform::process::is_suspended(pid).unwrap_or(false) {
                health.pause(now);
            } else {
                health.resume(now);
            }
            health.tick(now, &mut out);
        }

        let stopping = stop.load(Ordering::SeqCst);
        if let Some(t) = eof_at {
            if !stopping && !dead && t.elapsed() >= timings.eof_grace {
                // The VM still runs and the relay is gone: something had root
                // (design §6.7). Never re-authenticated.
                out.push(
                    RawEvent::new(Source::Sensor, kind::SENSOR_DEAD)
                        .field("source", "proc")
                        .field("reason", "relay stream ended while the VM runs"),
                );
                health.forget("proc");
                dead = true;
            }
        }
        for e in out.drain(..) {
            handle.record(e);
        }
        if stopping {
            break;
        }
    }
    if let Some(p) = parser.as_mut() {
        p.flush(&mut out);
    }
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

    fn no_proc(config: &mut SandboxConfig) {
        config
            .monitor
            .get_or_insert_with(Default::default)
            .layers
            .proc = Some(false);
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

    #[cfg(unix)]
    #[test]
    fn proc_collector_takes_one_relay_and_reports_its_death() {
        use nanosb_protocol::activity_relay::{self as wire, Kind};
        use std::io::{Read, Write};
        use std::os::unix::net::UnixStream;
        let d = tempfile::tempdir().unwrap();
        let act = d.path().join("activity");
        let (recorder, handle) = Recorder::start(
            ActivityWriter::open(&act, WriterOptions::default()).unwrap(),
            Arc::new(Redactor::with_random_key()),
            RecorderOptions::default(),
        );
        let quick = RelayTimings {
            gap: Duration::from_secs(60),
            connect_deadline: Duration::from_secs(60),
            eof_grace: Duration::from_millis(300),
        };
        let c = ProcCollector::start_with(d.path(), handle.clone(), false, quick).unwrap();
        let sock = d.path().join("monitor.sock");
        let mut relay = UnixStream::connect(&sock).unwrap();
        let hello = serde_json::to_vec(&wire::Hello {
            v: 1,
            arch: "x86_64".into(),
            pid: Some(50),
            abi: None,
        })
        .unwrap();
        relay.write_all(&wire::encode(Kind::Hello, &hello)).unwrap();
        let mut ack = [0u8; 5];
        relay.read_exact(&mut ack).unwrap();
        assert_eq!(ack[0], Kind::Ack as u8);
        // A second dialler is refused.
        let mut intruder = UnixStream::connect(&sock).unwrap();
        intruder
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        let mut b = [0u8; 1];
        assert_eq!(
            intruder.read(&mut b).unwrap_or(0),
            0,
            "closed without an ack"
        );
        for (i, (t, text)) in [
            (1300u16, r#"audit(1.0:9): arch=c000003e syscall=59 success=yes exit=0 pid=200 ppid=1 uid=1000 euid=1000 comm="ls" exe="/bin/ls""#),
            (1309, r#"audit(1.0:9): argc=2 a0="ls" a1="-la""#),
            (1320, "audit(1.0:9): "),
        ]
        .iter()
        .enumerate()
        {
            relay.write_all(&wire::record(i as u64 + 1, *t, text.as_bytes())).unwrap();
        }
        relay
            .write_all(&wire::heartbeat(
                4,
                &wire::AuditStatus {
                    enabled: 2,
                    lost: 3,
                    ..Default::default()
                },
            ))
            .unwrap();
        drop(relay); // the relay dies while the VM "runs"
        std::thread::sleep(Duration::from_millis(1200));
        c.stop();
        drop(handle);
        recorder.shutdown().unwrap();
        let evs: Vec<_> = ActivityReader::open(&act)
            .unwrap()
            .iter_from(0)
            .map(Result::unwrap)
            .collect();
        let find = |k: &str| evs.iter().find(|e| e.kind == k);
        let exec = find("proc.exec").expect("proc.exec");
        assert_eq!(exec.fields["argv"], serde_json::json!(["ls", "-la"]));
        assert_eq!(exec.origin, nanosb_monitor::Origin::Guest);
        assert!(evs
            .iter()
            .any(|e| e.kind == "sensor.start" && e.fields["source"] == "proc"));
        let lost = find("sensor.lost").expect("kernel lost count");
        assert_eq!(lost.fields["count"], 3);
        assert!(find("sensor.dead").is_some(), "relay death is reported");
        assert!(!d.path().join("monitor.sock").exists());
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
            // Networking on, so `net` is a real layer and not "not applicable".
            config.network.enabled = true;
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
