//! The VM subprocess's last log lines, kept in memory so a supervisor can say
//! why its VM exited during boot (the `state.json` `failure` reason) in every
//! front door — the local CLI/TUI/desktop and the cloud node agent / shim,
//! whose supervisor log may live elsewhere.
//!
//! The runtime forwards the VM's stderr/stdout into `tracing` as
//! `[vm-<id>] <line>` / `[vm-<id>-stdout] <line>`; [`VmLogTail`] is a
//! `tracing` layer that keeps the last [`KEEP`] such lines.
//!
//! The guest agent writes to the console's stderr, which the workload has after
//! it (and on Windows the kernel to the VM process's own log). [`Said`] keeps what a
//! boot says until the agent says that it is over. A workload's lines never count: it
//! could claim that its disk is damaged.

use std::collections::VecDeque;
use std::fmt;
use std::io::{Read, Seek, SeekFrom};
use std::sync::{mpsc, Arc, Mutex};
use std::time::Duration;

use nanosb_host::supervisor::{StartFailure, DISK_DAMAGED};
use runtime::runtime::BootOutput;
use tracing::field::{Field, Visit};
use tracing_subscriber::layer::Context;

/// How many VM lines are kept.
pub const KEEP: usize = 16;

/// How many of the last lines a failure reason quotes.
pub const QUOTED: usize = 2;

static TAIL: Mutex<VecDeque<String>> = Mutex::new(VecDeque::new());

/// A `tracing` layer that keeps the VM's last log lines ([`tail`]).
pub struct VmLogTail;

struct Message(Option<String>);

impl Visit for Message {
    fn record_str(&mut self, field: &Field, value: &str) {
        if field.name() == "message" {
            self.0 = Some(value.to_string());
        }
    }

    fn record_debug(&mut self, field: &Field, value: &dyn fmt::Debug) {
        if field.name() == "message" {
            self.0 = Some(format!("{value:?}"));
        }
    }
}

impl<S: tracing::Subscriber> tracing_subscriber::Layer<S> for VmLogTail {
    fn on_event(&self, event: &tracing::Event<'_>, _ctx: Context<'_, S>) {
        let mut m = Message(None);
        event.record(&mut m);
        if let Some(line) = m.0.as_deref().and_then(vm_line) {
            push(line);
        }
    }
}

/// The VM's own line in a forwarded log message (`[vm-<id>] <line>` or
/// `[vm-<id>-stdout] <line>`); `None` for any other message.
pub fn vm_line(message: &str) -> Option<&str> {
    let rest = message.strip_prefix("[vm-")?;
    let end = rest.find("] ")?;
    let line = rest[end + 2..].trim();
    (!line.is_empty()).then_some(line)
}

fn push(line: &str) {
    // Quoted in `state.json` and shown in terminals.
    let line = kernel_line(line).unwrap_or(line);
    let mut tail = TAIL.lock().unwrap_or_else(|e| e.into_inner());
    keep(&mut tail, super::guest_text::clean_middle(line));
}

fn keep(tail: &mut VecDeque<String>, line: String) {
    if tail.len() == KEEP {
        tail.pop_front();
    }
    tail.push_back(line);
}

/// The VM's last log lines, oldest first.
pub fn tail() -> Vec<String> {
    TAIL.lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .cloned()
        .collect()
}

/// Another boot begins: what an earlier run said says nothing about it.
pub fn forget() {
    TAIL.lock().unwrap_or_else(|e| e.into_inner()).clear();
}

/// What one boot says before anything but itself runs in the VM ([`BootOutput`]). Of
/// the console nothing counts that is not proven to be the boot's: its stderr has to
/// be read to its end without the line that says the boot is over.
#[derive(Debug, Clone)]
pub struct Said {
    at: BootOutput,
    heard: Arc<Mutex<Heard>>,
}

#[derive(Debug, Default)]
struct Heard {
    /// The guest agent's last lines.
    lines: VecDeque<String>,
    /// The kernel's, when they were looked at before the end ([`Said::note_kernel`]).
    kernel: Option<Vec<String>>,
    /// The agent said that the boot is over.
    over: bool,
    /// The console was read to its end: the VM is gone.
    ended: bool,
}

impl Said {
    pub fn new(at: BootOutput) -> Self {
        Self {
            at,
            heard: Arc::default(),
        }
    }

    fn heard(&self) -> std::sync::MutexGuard<'_, Heard> {
        self.heard.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The console's stderr without the line that ends the boot; what comes
    /// before that is listened to.
    pub fn through<R: Read>(&self, stderr: R) -> Through<R> {
        Through {
            stderr,
            said: self.clone(),
            held: Vec::new(),
            line: Vec::new(),
            ready: VecDeque::new(),
        }
    }

    /// Read what a boot that failed left on the console's stderr to its end; no
    /// longer than `at_most`, should a VM still have it.
    pub fn read_rest(&self, stderr: impl Read + Send + 'static, at_most: Duration) {
        let mut rest = self.through(stderr);
        let (done, wait) = mpsc::channel::<()>();
        std::thread::spawn(move || {
            let _done = done;
            let _ = std::io::copy(&mut rest, &mut std::io::sink());
        });
        let _ = wait.recv_timeout(at_most);
    }

    /// Look at the kernel's lines now: the VM process's log goes with the VM.
    pub fn note_kernel(&self) {
        let lines = self.kernel();
        self.heard().kernel = Some(lines);
    }

    fn kernel(&self) -> Vec<String> {
        match &self.at.kernel_log {
            Some(log) => kernel_lines(log, self.at.kernel_log_from),
            // No workload writes there.
            None => tail(),
        }
    }

    /// The kernel's last lines and then the guest agent's: these only when the VM ended
    /// while it booted. Otherwise there are only the kernel's that are in this
    /// process's log.
    pub fn lines(&self) -> Vec<String> {
        let mut heard = self.heard();
        // (The agent's other word for it, in a file.)
        let ran = std::fs::metadata(&self.at.ran_sign).is_ok_and(|m| m.len() > 0);
        let booting = heard.ended && !heard.over && !ran;
        if !booting && self.at.kernel_log.is_some() {
            return Vec::new();
        }
        let kernel = heard.kernel.take();
        let mut all = kernel.unwrap_or_else(|| self.kernel());
        if !booting {
            return all;
        }
        all.extend(heard.lines.iter().cloned());
        all
    }
}

/// See [`Said::through`].
pub struct Through<R> {
    stderr: R,
    said: Said,
    /// Read, and maybe the beginning of the line that ends the boot.
    held: Vec<u8>,
    /// The agent's line that is not whole yet.
    line: Vec<u8>,
    /// To be given to the reader.
    ready: VecDeque<u8>,
}

impl<R: Read> Read for Through<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let mut chunk = [0u8; 4096];
        while self.ready.is_empty() {
            let n = self.stderr.read(&mut chunk)?;
            if n == 0 {
                let rest = std::mem::take(&mut self.held);
                self.listen(&rest);
                self.said.heard().ended = true;
                self.ready.extend(rest);
                break;
            }
            self.take(&chunk[..n]);
        }
        self.ready.read(buf)
    }
}

impl<R> Through<R> {
    fn take(&mut self, chunk: &[u8]) {
        if self.said.heard().over {
            self.ready.extend(chunk);
            return;
        }
        self.held.extend_from_slice(chunk);
        let mark = format!("{}\n", self.said.at.end_mark).into_bytes();
        if let Some(at) = self.held.windows(mark.len()).position(|w| w == mark) {
            let after = self.held.split_off(at + mark.len());
            self.held.truncate(at);
            let boot = std::mem::take(&mut self.held);
            self.said.heard().over = true;
            self.ready.extend(boot);
            self.ready.extend(after);
            return;
        }
        // All but what the mark may begin with.
        let most = (mark.len() - 1).min(self.held.len());
        let begun = (1..=most).rev().find(|n| self.held.ends_with(&mark[..*n]));
        let rest = self.held.split_off(self.held.len() - begun.unwrap_or(0));
        let boot = std::mem::replace(&mut self.held, rest);
        self.listen(&boot);
        self.ready.extend(boot);
    }

    fn listen(&mut self, boot: &[u8]) {
        self.line.extend_from_slice(boot);
        while let Some(end) = self.line.iter().position(|b| *b == b'\n') {
            let line: Vec<u8> = self.line.drain(..=end).collect();
            let line = super::guest_text::clean_middle(&String::from_utf8_lossy(&line));
            if !line.is_empty() {
                keep(&mut self.said.heard().lines, line);
            }
        }
        // (A path alone can have 4096 bytes.)
        if self.line.len() > 16 * 1024 {
            self.line.clear();
        }
    }
}

/// Most bytes read of the VM process's log.
const KERNEL_LOG_READ: u64 = 256 * 1024;

/// The guest console's last lines in the VM process's log, since this start.
/// libkrun writes them as `[<time> ERROR init_or_kernel] <line>`.
fn kernel_lines(log: &std::path::Path, start: u64) -> Vec<String> {
    let read = || -> std::io::Result<Vec<u8>> {
        let mut log = std::fs::File::open(log)?;
        let end = log.metadata()?.len();
        let from = start.max(end.saturating_sub(KERNEL_LOG_READ));
        log.seek(SeekFrom::Start(from))?;
        let mut text = Vec::new();
        log.take(KERNEL_LOG_READ).read_to_end(&mut text)?;
        Ok(text)
    };
    let text = read().unwrap_or_default();
    let lines: Vec<String> = String::from_utf8_lossy(&text)
        .lines()
        .filter_map(kernel_line)
        .map(super::guest_text::clean_middle)
        .filter(|l| !l.is_empty())
        .collect();
    lines[lines.len().saturating_sub(KEEP)..].to_vec()
}

fn kernel_line(record: &str) -> Option<&str> {
    let (head, line) = record.strip_prefix('[')?.split_once("] ")?;
    head.ends_with(" init_or_kernel").then_some(line)
}

/// What the VM boots from ([`set_disks`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
enum Root {
    /// Disk mode: the image's shared disk and the sandbox's own.
    Image,
    /// Disk mode too, over a disk image the user gave as the root.
    Users,
    /// A folder: no disk of it is the sandbox's own.
    Folder,
}

static ROOT: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(Root::Image as u8);

/// Tell what `config`'s disks are, for [`exit_reason`] to name a damaged one.
pub fn set_disks(config: &runtime::config::SandboxConfig) {
    ROOT.store(root_of(config) as u8, std::sync::atomic::Ordering::SeqCst);
}

fn root_of(config: &runtime::config::SandboxConfig) -> Root {
    use runtime::config::RootfsSource;
    match config.rootfs.as_ref().map(|r| r.source) {
        Some(RootfsSource::DiskImage) => Root::Users,
        Some(RootfsSource::LocalDir) => Root::Folder,
        _ if runtime::sandbox::disk_mode(config) => Root::Image,
        _ => Root::Folder,
    }
}

/// The guest's names of the disks a disk-mode VM boots from, by the order the
/// drivers attach them in: the image's shared one and the sandbox's own.
/// (Windows boots the guest agent from a disk before them.) Docker's data
/// disk and mounted disk images follow.
const IMAGE_DISK: &str = if cfg!(windows) { "vdb" } else { "vda" };
const OWN_DISK: &str = if cfg!(windows) { "vdc" } else { "vdb" };

/// What ext4 says of content that is not what it should be, in the kernels the
/// runtime ships (Linux 6.12, on Windows 7.3), lower case. Any other error of its
/// may be the host's: "unable to read itable block" and its like say only that a
/// block could not be read this time.
const BAD_CONTENT: &[&str] = &[
    "iget: ",
    "deleted inode referenced",
    "bad inode number",
    "bad entry in directory",
    "bad header/extent",
    "directory fails checksum",
    "failed checksum",
    "bad block bitmap checksum",
    "invalid block bitmap",
    "block bitmap and bg descriptor inconsistent",
    "corrupt",
];

/// What it says when a block could not be read, whatever else is in the line.
const NOT_READ: &[&str] = &[
    "i/o error",
    "io error",
    "io failure",
    "aborted journal",
    "error -5",
    "unable to read",
    "cannot read",
    "read error",
    "error reading",
    "reading directory",
    "error while reading",
];

/// The guest's name of a disk in `line` between `mark` and `end`.
fn named<'a>(line: &'a str, mark: &str, end: &str) -> Option<&'a str> {
    let rest = &line[line.find(mark)? + mark.len()..];
    let n = rest
        .find(|c: char| !c.is_ascii_alphanumeric())
        .unwrap_or(rest.len());
    (n > 0 && rest[n..].starts_with(end)).then(|| &rest[..n])
}

/// The disk that `line`, one of the guest's lines `all`, calls damaged: the kernel
/// found content in its file system that can't be right, or can't mount it and
/// says of no read of it that failed.
fn damaged_disk<'a>(line: &'a str, all: &[String]) -> Option<&'a str> {
    let small = line.to_lowercase();
    let says = |any: &[&str]| any.iter().any(|w| small.contains(w));
    if says(NOT_READ) {
        return None;
    }
    if let Some(disk) = named(line, "EXT4-fs error (device ", ")") {
        return says(BAD_CONTENT).then_some(disk);
    }
    let refused = [
        "structure needs cleaning",
        "invalid argument",
        "bad message",
    ];
    let disk = if small.contains("error loading journal") {
        named(line, "EXT4-fs (", ")")
    } else if says(&refused) {
        named(line, "mount /dev/", " on ")
    } else {
        None
    };
    let unread = |disk: &str| {
        all.iter().any(|l| {
            ["I/O error, dev ", "Buffer I/O error on dev "]
                .iter()
                .any(|mark| named(l, mark, ",") == Some(disk))
        })
    };
    disk.filter(|d| !unread(d))
}

fn damaged_disks(lines: &[String]) -> Vec<&str> {
    let of = |l| damaged_disk(l, lines);
    lines.iter().filter_map(|l| of(l)).collect()
}

/// Why a start failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reason {
    pub text: String,
    /// It is the sandbox's own disk ([`StartFailure::disk_damaged`]).
    pub disk_damaged: bool,
}

impl Reason {
    fn plain(text: String) -> Self {
        Self {
            text,
            disk_damaged: false,
        }
    }

    /// The same, of a sandbox whose own disk is `disk`. Of one whose file system is
    /// destroyed the kernel says nothing that gets here: it finds none there at all.
    pub fn of_disk(self, disk: &std::path::Path) -> Self {
        let destroyed = || matches!(runtime::disk_image::disk_uuid(disk), Ok(None));
        match self.disk_damaged || !destroyed() {
            true => self,
            false => Self {
                text: format!("{DISK_DAMAGED} ({})", self.text),
                disk_damaged: true,
            },
        }
    }

    /// The failure to record, in the boot phase `phase`.
    pub fn failure(self, phase: &str) -> StartFailure {
        StartFailure {
            phase: phase.to_string(),
            reason: self.text,
            disk_damaged: Some(self.disk_damaged),
        }
    }
}

/// How the guest agent's line begins, after the logger's prefix, that says why it
/// gave up the boot. The agent also leaves the reason in a file, as the line can be
/// lost: the supervisor adds it to the lines in this form.
pub const GAVE_UP: &str = "exec-agent boot: ";

/// The lines that say most about a boot that failed: the guest agent's own
/// reason, else the last [`QUOTED`] ones. Other parts of the VM can still write
/// after the agent did.
fn telling(lines: &[String]) -> &[String] {
    match lines.iter().rposition(|l| l.contains(GAVE_UP)) {
        Some(n) => &lines[n..=n],
        None => &lines[lines.len().saturating_sub(QUOTED)..],
    }
}

/// Why the boot failed when the VM exited before its guest exec agent
/// answered: that, the exit code when known, and the [`telling`] lines.
/// `command` is the workload's program where the guest itself ends with a shell's
/// codes when that cannot be executed (a disk root), else `None`.
pub fn exit_reason(lines: &[String], exit_code: Option<i32>, command: Option<&str>) -> Reason {
    exit_reason_before("its guest agent answered", lines, exit_code, command)
}

/// [`exit_reason`] for a sandbox without an exec channel, whose agent nobody asked.
pub fn no_run_reason(lines: &[String], exit_code: Option<i32>, command: Option<&str>) -> Reason {
    exit_reason_before("the sandbox's program ran", lines, exit_code, command)
}

fn exit_reason_before(
    what: &str,
    lines: &[String],
    exit_code: Option<i32>,
    command: Option<&str>,
) -> Reason {
    let program = match (exit_code, command) {
        (Some(127), Some(c)) => Some(format!(
            "{c:?} was not found in the sandbox, or its interpreter was not (code 127)"
        )),
        (Some(126), Some(c)) => Some(format!("{c:?} cannot be run in the sandbox (code 126)")),
        _ => None,
    };
    let quoted = match program {
        Some(_) => &[],
        None => telling(lines),
    };
    let mut reason = program.unwrap_or_else(|| match exit_code {
        Some(code) => format!("the VM exited (code {code}) before {what}"),
        None => format!("the VM exited before {what}"),
    });
    if !quoted.is_empty() {
        reason.push_str(": ");
        reason.push_str(&quoted.join("; "));
    }
    say_damaged(reason, lines)
}

/// Name a damaged disk first, with the way out: the sandbox's own before any
/// other the lines mention.
fn say_damaged(reason: String, lines: &[String]) -> Reason {
    let root = match ROOT.load(std::sync::atomic::Ordering::SeqCst) {
        r if r == Root::Users as u8 => Root::Users,
        r if r == Root::Folder as u8 => Root::Folder,
        _ => Root::Image,
    };
    say_damaged_of(reason, lines, root)
}

fn say_damaged_of(reason: String, lines: &[String], root: Root) -> Reason {
    let disks = damaged_disks(lines);
    let own = root != Root::Folder && disks.contains(&OWN_DISK);
    let what = if !own && root == Root::Users && disks.contains(&IMAGE_DISK) {
        "the disk image you gave as the sandbox's root is damaged: repair it or use another"
            .to_string()
    } else if own {
        DISK_DAMAGED.to_string()
    } else if root == Root::Image && disks.contains(&IMAGE_DISK) {
        "the shared disk of the sandbox's image is damaged, not its own: stop every sandbox and \
         delete the `ext4` folder in the nanosandbox home; the disk is built again from the \
         downloaded image"
            .to_string()
    } else if let Some(d) = disks.first() {
        format!(
            "a disk mounted in the sandbox ({d}) is damaged, not its own: Docker's data disk or a \
             mounted disk image"
        )
    } else {
        return Reason::plain(reason);
    };
    Reason {
        text: format!("{what} ({reason})"),
        disk_damaged: own,
    }
}

/// Why the boot failed when the VM ran but its guest exec agent did not
/// answer within `cap`: that, and the VM's last [`QUOTED`] lines. Not once the
/// workload `ran`: they may be its own.
pub fn timeout_reason(lines: &[String], cap: Duration, ran: bool) -> Reason {
    let mut reason = format!("the guest agent did not answer within {} s", cap.as_secs());
    if ran {
        return Reason::plain(reason);
    }
    let quoted = &lines[lines.len().saturating_sub(QUOTED)..];
    if !quoted.is_empty() {
        reason.push_str("; the VM's last lines: ");
        reason.push_str(&quoted.join("; "));
    }
    say_damaged(reason, lines)
}

/// The reason of a start whose exec socket others may be able to open.
pub fn unrestricted_reason(why: std::io::ErrorKind) -> Reason {
    Reason::plain(format!(
        "the sandbox's exec.sock could not be restricted to its owner: {why}"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tracing_subscriber::layer::SubscriberExt;

    #[test]
    fn only_the_vms_own_lines_are_read() {
        assert_eq!(
            vm_line("[vm-e4799a41] Couldn't find or load libkrunfw.5.dylib"),
            Some("Couldn't find or load libkrunfw.5.dylib")
        );
        assert_eq!(vm_line("[vm-e4799a41-stdout] hello"), Some("hello"));
        assert_eq!(vm_line("VM exited for sandbox 'x'"), None);
        assert_eq!(vm_line("[vm-e4799a41] "), None);
    }

    #[test]
    fn the_agents_own_reason_is_quoted() {
        let lines = [
            "[2026-12-26T20:41:06Z ERROR init_or_kernel] exec-agent boot: the volume at /home/developer: Invalid argument",
            "init: configure_static_network: eth0",
            "init: wrote /etc/resolv.conf",
        ]
        .map(String::from);
        let reason = exit_reason(&lines, Some(125), None);
        assert!(
            reason
                .text
                .ends_with("exec-agent boot: the volume at /home/developer: Invalid argument"),
            "{reason:?}"
        );
        assert!(exit_reason(&lines[1..], Some(125), None)
            .text
            .contains("eth0; init: wrote"));
    }

    #[test]
    fn the_layer_keeps_the_last_vm_lines() {
        let _guard = TAIL_TEST.lock().unwrap_or_else(|e| e.into_inner());
        let subscriber = tracing_subscriber::registry().with(VmLogTail);
        tracing::subscriber::with_default(subscriber, || {
            tracing::info!("not a vm line");
            for i in 0..(KEEP + 3) {
                tracing::info!("[vm-tailtest] line {}", i);
            }
            tracing::info!(
                "[vm-tailtest] internal-boot-vm: configure_and_start_vm failed: krun_start_enter failed with code -2"
            );
        });
        let tail = tail();
        assert!(tail.len() <= KEEP);
        assert_eq!(
            tail.last().map(String::as_str),
            Some("internal-boot-vm: configure_and_start_vm failed: krun_start_enter failed with code -2")
        );
        assert!(!tail.iter().any(|l| l == "not a vm line"));
        // The next boot begins with none.
        forget();
        assert!(!super::tail().iter().any(|l| l.contains("krun_start_enter")));
    }

    const MARK: &str = "nanosb-boot-end-1";

    /// [`TAIL`] is one for the process.
    static TAIL_TEST: Mutex<()> = Mutex::new(());

    /// A Windows start: its console and the log of its VM process.
    struct Boot {
        said: Said,
        _dir: tempfile::TempDir,
    }

    impl Boot {
        /// `before`: what an earlier start of the supervisor left in the log.
        fn new(before: &str) -> Self {
            let dir = tempfile::tempdir().unwrap();
            let at = BootOutput {
                end_mark: MARK.to_string(),
                ran_sign: dir.path().join("workload-ran"),
                kernel_log: Some(dir.path().join("vm.log")),
                kernel_log_from: before.len() as u64,
            };
            std::fs::write(at.kernel_log.as_ref().unwrap(), before).unwrap();
            Self {
                said: Said::new(at),
                _dir: dir,
            }
        }

        fn kernel_log(&self) -> &std::path::Path {
            self.said.at.kernel_log.as_ref().unwrap()
        }

        fn log(&self, line: &str) {
            use std::io::Write;
            let mut f = std::fs::OpenOptions::new()
                .append(true)
                .open(self.kernel_log())
                .unwrap();
            writeln!(
                f,
                "[2026-12-26T21:32:36.123457Z ERROR init_or_kernel] {line}\r"
            )
            .unwrap();
        }

        /// The console says `text`, in pieces of `size`, and ends; what is
        /// passed on.
        fn console(&self, text: &str, size: usize) -> String {
            struct Pieces<'a>(&'a [u8], usize);
            impl Read for Pieces<'_> {
                fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                    let n = self.1.min(self.0.len()).min(buf.len());
                    self.0.read(&mut buf[..n])
                }
            }
            let mut out = String::new();
            let mut all = self.said.through(Pieces(text.as_bytes(), size));
            all.read_to_string(&mut out).unwrap();
            out
        }
    }

    fn damaged_line() -> String {
        format!("EXT4-fs error (device {OWN_DISK}): __ext4_fill_super:5487: inode #2: comm exec-agent: iget: special inode unallocated")
    }

    const NONE: [&str; 0] = [];

    #[test]
    fn a_boot_without_forwarded_lines_says_why_it_failed() {
        let old = format!(
            "[2026-12-26T21:30:00.000001Z ERROR init_or_kernel] {}\r\n",
            damaged_line()
        );
        for size in [1, 7, 4096] {
            let boot = Boot::new(&old);
            boot.log("[    0.2] a line");
            let log = "[nanosb-vm +12ms] running\n[t WARN  devices] init_or_kernel] no\n";
            let mut text = std::fs::read_to_string(boot.kernel_log()).unwrap();
            text.push_str(log);
            std::fs::write(boot.kernel_log(), text).unwrap();
            boot.log(&damaged_line());
            let mount = format!("exec-agent boot: mount /dev/{OWN_DISK} on /.nanosb/rw: Structure needs cleaning (os error 117)");
            // (The last line looks as if the mark began.)
            let said = format!("{mount}\nnanosb-boot-\n");
            assert_eq!(boot.console(&said, size), said);
            let lines = boot.said.lines();
            let want = ["[ 0.2] a line", &damaged_line(), &mount, "nanosb-boot-"];
            assert_eq!(lines, want, "none of an earlier start's");
            let reason = exit_reason(&lines, Some(125), None);
            assert!(reason.text.starts_with(DISK_DAMAGED), "{reason:?}");
            assert!(reason.text.contains(&mount) && reason.disk_damaged);
        }
    }

    /// The guest finds no file system on a disk whose superblock is gone, and nothing of
    /// that is in its lines.
    #[test]
    fn a_destroyed_disk_is_damaged() {
        let dir = tempfile::tempdir().unwrap();
        let disk = dir.path().join("rw.ext4");
        let of = |bytes: &[u8]| {
            std::fs::write(&disk, bytes).unwrap();
            exit_reason(&["a line".into()], Some(125), None).of_disk(&disk)
        };
        for gone in [0, 0xff] {
            let reason = of(&[gone; 8192]);
            assert!(reason.disk_damaged, "{reason:?}");
            assert!(reason.text.starts_with(DISK_DAMAGED) && reason.text.contains("a line"));
        }
        let mut sound = [0; 8192];
        sound[1080..1082].copy_from_slice(&0xef53u16.to_le_bytes());
        assert!(!of(&sound).disk_damaged);
        // There is none, or it can't be read: nobody knows.
        assert!(!of(b"").disk_damaged);
        std::fs::remove_file(&disk).unwrap();
        let reason = exit_reason(&NONE.map(String::from), None, None).of_disk(&disk);
        assert!(!reason.disk_damaged);
    }

    /// Whatever became of the note in the file: it was never written, is empty,
    /// or was emptied.
    #[test]
    fn a_workload_cannot_claim_a_damaged_disk() {
        for note in [None, Some(""), Some("1")] {
            for size in [1, 5, 4096] {
                let boot = Boot::new("");
                if let Some(note) = note {
                    std::fs::write(&boot.said.at.ran_sign, note).unwrap();
                }
                boot.log(&damaged_line());
                let its = format!("token=secret\n{}\n", damaged_line());
                let all = format!("a notice\n{MARK}\n{its}");
                // The mark is not shown.
                assert_eq!(boot.console(&all, size), format!("a notice\n{its}"));
                assert_eq!(boot.said.lines(), NONE, "{note:?}, {size}");
            }
        }
        // Until the console ended nobody knows.
        let boot = Boot::new("");
        let line = format!("{}\n", damaged_line());
        let mut open = boot.said.through(line.as_bytes().chain(Pending));
        open.read_exact(&mut vec![0; line.len()]).unwrap();
        assert_eq!(boot.said.lines(), NONE);
        // Where the lines are forwarded they are not even quoted.
        let cap = Duration::from_secs(30);
        let said = |ran| timeout_reason(&[damaged_line()], cap, ran);
        assert!(said(false).disk_damaged);
        assert_eq!(
            said(true).text,
            "the guest agent did not answer within 30 s"
        );
        assert!(!said(true).disk_damaged);
    }

    /// A console that says nothing more, but is not over.
    struct Pending;

    impl Read for Pending {
        fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
            Err(std::io::ErrorKind::WouldBlock.into())
        }
    }

    #[test]
    fn what_a_failed_boot_left_on_the_console_is_read() {
        use std::io::Write;
        let boot = Boot::new("");
        let (stderr, mut guest) = std::io::pipe().unwrap();
        guest.write_all(b"exec-agent boot: no git\n").unwrap();
        boot.log("before");
        boot.said.note_kernel();
        std::fs::remove_file(boot.kernel_log()).unwrap();
        // A VM still has it: not for ever, and nothing is proven.
        let half = Said::new(boot.said.at.clone());
        half.read_rest(stderr.try_clone().unwrap(), Duration::from_millis(300));
        assert_eq!(half.lines(), NONE);
        drop(guest);
        let (stderr, mut guest) = std::io::pipe().unwrap();
        guest.write_all(b"exec-agent boot: no git\n").unwrap();
        drop(guest);
        boot.said.read_rest(stderr, Duration::from_secs(60));
        assert_eq!(boot.said.lines(), ["before", "exec-agent boot: no git"]);
    }

    /// macOS and Linux: the kernel's lines are in this process's log, and stay there when
    /// the workload speaks.
    #[test]
    fn a_failed_boot_says_the_agents_reason_after_the_forwarded_lines() {
        let _guard = TAIL_TEST.lock().unwrap_or_else(|e| e.into_inner());
        let boot = |console: &str| {
            let mut boot = Boot::new("");
            boot.said.at.kernel_log = None;
            forget();
            push("[2026-12-28T07:42:47.753337Z ERROR init_or_kernel] eth0 is up");
            assert_eq!(
                boot.console(console, 7),
                console.replace(&format!("{MARK}\n"), "")
            );
            boot.said.lines()
        };
        let why = "exec-agent boot: rootfs patches: remove /etc: Is a directory";
        let lines = boot(&format!("{why} \u{1b}[31m\n"));
        assert_eq!(lines, ["eth0 is up", &format!("{why} [31m")]);
        let said = exit_reason(&lines, Some(125), None).text;
        assert!(said.contains("code 125") && said.contains(why), "{said}");
        assert!(!said.contains("eth0"), "what is not the reason: {said}");
        // The boot of a kernel that gave up has no word of the agent.
        let lines = boot("");
        assert_eq!(lines, ["eth0 is up"]);
        assert_eq!(
            boot(&format!("{MARK}\n{}\n", damaged_line())),
            ["eth0 is up"]
        );
    }

    /// The lines of the kernels the runtime ships.
    #[test]
    fn a_block_that_could_not_be_read_is_no_damage() {
        let error = |what: &str| {
            format!("EXT4-fs error (device {OWN_DISK}): f:1: inode #2: comm exec-agent: {what}")
        };
        let own = |lines: &[String]| exit_reason(lines, Some(125), None).disk_damaged;
        for what in [
            "unable to read itable block",
            "Cannot read block bitmap - block_group = 1, block_bitmap = 9",
            "Cannot read inode bitmap - block_group = 1, inode_bitmap = 9",
            "block 9 read error",
            "error -5 reading directory block",
            "error while reading EA inode 12 err=-5",
            "IO error syncing itable block",
            "something nobody knows",
        ] {
            assert!(!own(&[error(what)]), "{what}");
        }
        for what in [
            "iget: special inode unallocated",
            "iget: checksum invalid",
            "deleted inode referenced: 12",
            "bad entry in directory: rec_len is smaller than minimal - offset=0",
            "pblk 9 bad header/extent: invalid magic - magic 0",
            "bg 0: bad block bitmap checksum",
            "corrupted in-inode xattr: bad magic number in in-inode xattr",
        ] {
            assert!(own(&[error(what)]), "{what}");
        }
        // A journal or a mount that failed, for no reason that is said: not
        // when a read of that disk failed.
        let mount = "exec-agent boot: mount /dev/{} on /x: Invalid argument (os error 22)";
        for line in ["EXT4-fs ({}): error loading journal", mount] {
            let line = line.replace("{}", OWN_DISK);
            assert!(own(std::slice::from_ref(&line)), "{line}");
            for disk in [OWN_DISK, "vdq"] {
                let read = format!("I/O error, dev {disk}, sector 8 op 0x0:(READ) flags 0x0");
                assert_eq!(own(&[read, line.clone()]), disk != OWN_DISK, "{line}");
            }
        }
    }

    #[test]
    fn the_reason_quotes_the_last_lines() {
        let lines: Vec<String> = [
            "nanosb-seatbelt: confinement applied",
            "Couldn't find or load libkrunfw.5.dylib",
            "internal-boot-vm: configure_and_start_vm failed: krun_start_enter failed with code -2",
        ]
        .map(String::from)
        .to_vec();
        assert_eq!(
            exit_reason(&lines, Some(1), Some("sh")).text,
            "the VM exited (code 1) before its guest agent answered: Couldn't find or load libkrunfw.5.dylib; internal-boot-vm: configure_and_start_vm failed: krun_start_enter failed with code -2"
        );
        assert_eq!(
            exit_reason(&[], None, None).text,
            "the VM exited before its guest agent answered"
        );
        // Of a sandbox without an exec channel nobody asked an agent.
        assert_eq!(
            no_run_reason(&lines[1..2], Some(134), None).text,
            "the VM exited (code 134) before the sandbox's program ran: Couldn't find or load libkrunfw.5.dylib"
        );
        // The program itself is the reason, not what the VM logged last.
        assert_eq!(
            exit_reason(&lines, Some(127), Some("/no/such")).text,
            "\"/no/such\" was not found in the sandbox, or its interpreter was not (code 127)"
        );
        // On a directory root the program itself may have said so.
        assert!(exit_reason(&lines, Some(127), None)
            .text
            .starts_with("the VM exited (code 127)"));
        assert_eq!(
            exit_reason(&lines, Some(126), Some("/tmp")).text,
            "\"/tmp\" cannot be run in the sandbox (code 126)"
        );
    }

    #[test]
    fn a_damaged_disk_is_named_with_the_way_out() {
        let said = |lines: &[String]| {
            let r = exit_reason(lines, Some(125), None).text;
            assert!(r.contains(lines.last().unwrap()), "{r}");
            r
        };
        let lookup = |d: &str| {
            format!(
                "EXT4-fs error (device {d}): ext4_lookup:1821: inode #2: deleted inode referenced"
            )
        };
        let mount = |d: &str, at: &str| {
            format!(
                "exec-agent: boot: mount /dev/{d} on {at}: Structure needs cleaning (os error 117)"
            )
        };
        let own = |r: &str| r.starts_with(DISK_DAMAGED);
        assert!(own(&said(&[lookup(OWN_DISK)])));
        assert!(own(&said(&[mount(OWN_DISK, "/.nanosb/rw")])));
        // Named by its device, whatever else the lines say.
        let full = format!("I/O error, dev {OWN_DISK}, sector 8");
        let rest = "cp: write error: No space left on device".to_string();
        assert!(own(&said(&[full.clone(), lookup(OWN_DISK), rest.clone()])));
        assert!(own(&said(&[lookup("vdd"), lookup(OWN_DISK)])));
        // A program that can't be read from it, or is gone with it.
        for code in [126, 127] {
            let r = exit_reason(&[lookup(OWN_DISK)], Some(code), Some("sh")).text;
            assert!(own(&r) && r.contains(&format!("(code {code})")), "{r}");
        }
        // Another disk is not the sandbox's own.
        for line in [lookup(IMAGE_DISK), mount(IMAGE_DISK, "/.nanosb/lower")] {
            let r = said(&[line]);
            assert!(r.contains("the shared disk of the sandbox's image") && !own(&r));
        }
        let r = said(&[lookup("vdd")]);
        assert!(
            r.contains("(vdd)") && r.contains("Docker") && !own(&r),
            "{r}"
        );
        // Over a root image of the user's the sandbox has its own disk too.
        assert!(say_damaged_of("why".into(), &[lookup(OWN_DISK)], Root::Users).disk_damaged);
        // That image, or a folder's: no disk is the sandbox's own.
        let of = |d: &str, root| {
            let r = say_damaged_of("why".into(), &[lookup(d)], root);
            assert!(!r.disk_damaged, "{r:?}");
            r.text
        };
        assert!(of(IMAGE_DISK, Root::Users).contains("you gave as the sandbox's root"));
        for (d, root) in [
            ("vdd", Root::Users),
            ("vda", Root::Folder),
            ("vdb", Root::Folder),
        ] {
            assert!(of(d, root).contains("a disk mounted in the sandbox"), "{d}");
        }
        for root in [Root::Image, Root::Users, Root::Folder] {
            let r = say_damaged_of("why".into(), &[], root);
            assert_eq!(r, Reason::plain("why".into()));
        }
        // The host could not read or write it: no damage.
        for line in [
            full,
            rest,
            format!("EXT4-fs error (device {OWN_DISK}): ext4_journal_check_start:83: Detected aborted journal"),
            format!("EXT4-fs (device {OWN_DISK}): previous I/O error to superblock detected"),
        ] {
            assert!(said(&[line]).starts_with("the VM exited"));
        }
    }

    #[test]
    fn a_guest_that_never_answers_is_reported_with_the_vms_last_lines() {
        let lines: Vec<String> = ["mounted /agent", "eth0 configured with IP 192.168.127.2"]
            .map(String::from)
            .to_vec();
        assert_eq!(
            timeout_reason(&lines, Duration::from_secs(30), false).text,
            "the guest agent did not answer within 30 s; the VM's last lines: mounted /agent; eth0 configured with IP 192.168.127.2"
        );
        assert_eq!(
            timeout_reason(&[], Duration::from_secs(30), false).text,
            "the guest agent did not answer within 30 s"
        );
    }
}
