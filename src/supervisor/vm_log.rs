//! The VM subprocess's last log lines, kept in memory so a supervisor can say
//! why its VM exited during boot (the `state.json` `failure` reason) in every
//! front door — the local CLI/TUI/desktop and the cloud node agent / shim,
//! whose supervisor log may live elsewhere.
//!
//! The runtime forwards the VM's stderr/stdout into `tracing` as
//! `[vm-<id>] <line>` / `[vm-<id>-stdout] <line>`; [`VmLogTail`] is a
//! `tracing` layer that keeps the last [`KEEP`] such lines.
//!
//! On Windows nothing is forwarded: the guest agent writes to the console's
//! stderr, which the workload has after it, and the kernel to the VM process's
//! own log. There [`Said`] keeps what a boot says until its workload runs. A
//! workload's lines never count: it could claim that its disk is damaged.

use std::collections::VecDeque;
use std::fmt;
use std::io::{Read, Seek, SeekFrom};
use std::sync::{mpsc, Arc, Mutex};
use std::time::Duration;

use nanosb_host::supervisor::DISK_DAMAGED;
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
    keep(&TAIL, super::guest_text::clean(line));
}

fn keep(tail: &Mutex<VecDeque<String>>, line: String) {
    let mut tail = tail.lock().unwrap_or_else(|e| e.into_inner());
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

/// What one boot says before its workload runs, where the VM's lines are not
/// in this process's log ([`BootOutput`]).
#[derive(Debug, Clone)]
pub struct Said {
    at: BootOutput,
    /// The guest agent's last lines.
    lines: Arc<Mutex<VecDeque<String>>>,
}

impl Said {
    pub fn new(at: BootOutput) -> Self {
        Self {
            at,
            lines: Arc::default(),
        }
    }

    fn ran(&self) -> bool {
        std::fs::metadata(&self.at.ran_sign).is_ok_and(|m| m.len() > 0)
    }

    /// Takes the console's stderr, chunk by chunk, until the workload runs.
    pub fn listen(&self) -> Listener {
        Listener {
            said: Some(self.clone()),
            pending: Vec::new(),
        }
    }

    /// Read what a boot that failed left on the console's stderr: to its end,
    /// or for `at_most` while the VM still runs.
    pub fn read_rest(&self, mut stderr: impl Read + Send + 'static, at_most: Duration) {
        let mut listener = self.listen();
        let (done, wait) = mpsc::channel::<()>();
        std::thread::spawn(move || {
            let _done = done;
            let mut buf = [0u8; 4096];
            while let Ok(n @ 1..) = stderr.read(&mut buf) {
                listener.output(&buf[..n]);
            }
        });
        let _ = wait.recv_timeout(at_most);
    }

    /// The kernel's last lines and then the guest agent's; none once the
    /// workload ran.
    pub fn lines(&self) -> Vec<String> {
        let mut all = kernel_lines(&self.at);
        all.extend(self.lines.lock().unwrap_or_else(|e| e.into_inner()).clone());
        // Looked at last: what was read before it ran is the boot's.
        match self.ran() {
            true => Vec::new(),
            false => all,
        }
    }
}

/// See [`Said::listen`].
pub struct Listener {
    /// `None` once the workload ran.
    said: Option<Said>,
    pending: Vec<u8>,
}

impl Listener {
    /// `chunk` was just read. The guest notes that the workload runs before it
    /// executes it, so what was read while there is no such note is the boot's.
    pub fn output(&mut self, chunk: &[u8]) {
        let Some(said) = &self.said else { return };
        if said.ran() {
            self.said = None;
            return;
        }
        self.pending.extend_from_slice(chunk);
        while let Some(end) = self.pending.iter().position(|b| *b == b'\n') {
            let line: Vec<u8> = self.pending.drain(..=end).collect();
            let line = super::guest_text::clean(&String::from_utf8_lossy(&line));
            if !line.is_empty() {
                keep(&said.lines, line);
            }
        }
        if self.pending.len() > 4096 {
            self.pending.clear();
        }
    }
}

/// Most bytes read of the VM process's log.
const KERNEL_LOG_READ: u64 = 256 * 1024;

/// The guest console's last lines in the VM process's log, since this start.
/// libkrun writes them as `[<time> ERROR init_or_kernel] <line>`.
fn kernel_lines(at: &BootOutput) -> Vec<String> {
    let read = || -> std::io::Result<Vec<u8>> {
        let mut log = std::fs::File::open(&at.kernel_log)?;
        let end = log.metadata()?.len();
        let from = at.kernel_log_from.max(end.saturating_sub(KERNEL_LOG_READ));
        log.seek(SeekFrom::Start(from))?;
        let mut text = Vec::new();
        log.take(KERNEL_LOG_READ).read_to_end(&mut text)?;
        Ok(text)
    };
    let text = read().unwrap_or_default();
    let lines: Vec<String> = String::from_utf8_lossy(&text)
        .lines()
        .filter_map(kernel_line)
        .map(super::guest_text::clean)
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
    /// A disk image the user gave as the root.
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
/// The guest's name of a root disk the user gave.
const USERS_ROOT: &str = "vda";

/// The disk that `line`, one of the guest's, calls damaged: the kernel found
/// an error in its file system, or can't mount it. Not a line that says the
/// host could not read or write it (it is full).
fn damaged_disk(line: &str) -> Option<&str> {
    let name = |rest: &str, end: &str| -> Option<usize> {
        let n = rest
            .find(|c: char| !c.is_ascii_alphanumeric())
            .unwrap_or(rest.len());
        (n > 0 && rest[n..].starts_with(end)).then_some(n)
    };
    let after = |mark: &str, end: &str| {
        let rest = &line[line.find(mark)? + mark.len()..];
        name(rest, end).map(|n| &rest[..n])
    };
    let host = ["I/O error", "IO failure", "aborted journal", "error -5"];
    if host.iter().any(|h| line.contains(h)) {
        return None;
    }
    if let Some(d) = after("EXT4-fs error (device ", ")") {
        return Some(d);
    }
    if line.contains("error loading journal") {
        return after("EXT4-fs (", ")");
    }
    let refused = [
        "Structure needs cleaning",
        "Invalid argument",
        "Bad message",
    ];
    if refused.iter().any(|e| line.contains(e)) {
        return after("mount /dev/", " on ");
    }
    None
}

/// Why the boot failed when the VM exited before its guest exec agent
/// answered: that, the exit code when known, and the VM's last
/// [`QUOTED`] lines.
/// `command` is the workload's program where the guest itself ends with a shell's
/// codes when that cannot be executed (a disk root), else `None`.
pub fn exit_reason(lines: &[String], exit_code: Option<i32>, command: Option<&str>) -> String {
    let program = match (exit_code, command) {
        (Some(127), Some(c)) => Some(format!(
            "{c:?} was not found in the sandbox, or its interpreter was not (code 127)"
        )),
        (Some(126), Some(c)) => Some(format!("{c:?} cannot be run in the sandbox (code 126)")),
        _ => None,
    };
    let quoted = match program {
        Some(_) => &[],
        None => &lines[lines.len().saturating_sub(QUOTED)..],
    };
    let mut reason = program.unwrap_or_else(|| match exit_code {
        Some(code) => format!("the VM exited (code {code}) before its guest agent answered"),
        None => "the VM exited before its guest agent answered".to_string(),
    });
    if !quoted.is_empty() {
        reason.push_str(": ");
        reason.push_str(&quoted.join("; "));
    }
    say_damaged(&mut reason, lines);
    reason
}

/// [`exit_reason`] when the lines name a damaged disk, else `None`.
pub fn damage(lines: &[String], exit_code: i32) -> Option<String> {
    let named = lines.iter().any(|l| damaged_disk(l).is_some());
    named.then(|| exit_reason(lines, Some(exit_code), None))
}

/// Name a damaged disk first, with the way out: the sandbox's own before any
/// other the lines mention. Or say that the user's root can't be one.
fn say_damaged(reason: &mut String, lines: &[String]) {
    let root = match ROOT.load(std::sync::atomic::Ordering::SeqCst) {
        r if r == Root::Users as u8 => Root::Users,
        r if r == Root::Folder as u8 => Root::Folder,
        _ => Root::Image,
    };
    say_damaged_of(reason, lines, root);
}

fn say_damaged_of(reason: &mut String, lines: &[String], root: Root) {
    let disks: Vec<&str> = lines.iter().filter_map(|l| damaged_disk(l)).collect();
    let what = if root == Root::Users && disks.contains(&USERS_ROOT) {
        "the disk image you gave as the sandbox's root is damaged: repair it or use another"
            .to_string()
    } else if root == Root::Image && disks.contains(&OWN_DISK) {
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
    } else if root == Root::Users && cfg!(unix) {
        "a disk image can't be the sandbox's root on macOS and Linux yet: use an image from a \
         registry, or a folder (`local_dir`)"
            .to_string()
    } else {
        return;
    };
    *reason = format!("{what} ({reason})");
}

/// Why the boot failed when the VM ran but its guest exec agent did not
/// answer within `cap`: that, and the VM's last [`QUOTED`] lines. They name a
/// damaged disk only when the workload never `ran`: else they may be its own.
pub fn timeout_reason(lines: &[String], cap: Duration, ran: bool) -> String {
    let mut reason = format!("the guest agent did not answer within {} s", cap.as_secs());
    let quoted = &lines[lines.len().saturating_sub(QUOTED)..];
    if !quoted.is_empty() {
        reason.push_str("; the VM's last lines: ");
        reason.push_str(&quoted.join("; "));
    }
    if !ran {
        say_damaged(&mut reason, lines);
    }
    reason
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
    fn the_layer_keeps_the_last_vm_lines() {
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
                ran_sign: dir.path().join("workload-ran"),
                kernel_log: dir.path().join("vm.log"),
                kernel_log_from: before.len() as u64,
            };
            std::fs::write(&at.kernel_log, before).unwrap();
            // Empty, as the guest makes it.
            std::fs::write(&at.ran_sign, "").unwrap();
            Self {
                said: Said::new(at),
                _dir: dir,
            }
        }

        fn log(&self, text: &str) {
            use std::io::Write;
            let mut f = std::fs::OpenOptions::new()
                .append(true)
                .open(&self.said.at.kernel_log)
                .unwrap();
            f.write_all(text.as_bytes()).unwrap();
        }

        fn workload_runs(&self) {
            std::fs::write(&self.said.at.ran_sign, "1").unwrap();
        }
    }

    fn damaged_line() -> String {
        format!(
            "EXT4-fs error (device {OWN_DISK}): ext4_fill_super:5500: iget: root inode unallocated"
        )
    }

    #[test]
    fn a_boot_without_forwarded_lines_says_why_it_failed() {
        let old = format!(
            "[2026-12-26T21:30:00.000001Z ERROR init_or_kernel] {}\r\n",
            damaged_line()
        );
        let boot = Boot::new(&old);
        assert_eq!(
            boot.said.lines(),
            Vec::<String>::new(),
            "an earlier start's"
        );
        boot.log(&format!(
            "[nanosb-vm +12ms] running\n\
             [2026-12-26T21:32:36.123456Z WARN  devices] init_or_kernel] no\n\
             [2026-12-26T21:32:36.123457Z ERROR init_or_kernel] [    0.2] {}\r\n",
            damaged_line()
        ));
        let mount = format!("exec-agent boot: mount /dev/{OWN_DISK} on /.nanosb/rw: Structure needs cleaning (os error 117)");
        // In pieces, as a pipe gives it.
        let mut stderr = boot.said.listen();
        let (a, b) = mount.split_at(20);
        stderr.output(a.as_bytes());
        stderr.output(format!("{b}\nexec-agent: more\n").as_bytes());
        let lines = boot.said.lines();
        let kernel = format!("[ 0.2] {}", damaged_line());
        assert_eq!(lines, [kernel, mount, "exec-agent: more".to_string()]);
        let reason = exit_reason(&lines, Some(125), None);
        assert!(reason.starts_with(DISK_DAMAGED), "{reason}");
        assert!(reason.contains("Structure needs cleaning"), "{reason}");
    }

    #[test]
    fn a_workload_cannot_claim_a_damaged_disk() {
        let boot = Boot::new("");
        let mut stderr = boot.said.listen();
        stderr.output(b"exec-agent: a notice of the boot\n");
        boot.workload_runs();
        stderr.output(format!("{}\n", damaged_line()).as_bytes());
        // Also not by taking the note back, nor through the kernel's console.
        std::fs::write(&boot.said.at.ran_sign, "").unwrap();
        stderr.output(format!("{}\n", damaged_line()).as_bytes());
        assert_eq!(boot.said.lines(), ["exec-agent: a notice of the boot"]);
        boot.workload_runs();
        boot.log(&format!(
            "[2026-12-26T21:32:36.123457Z ERROR init_or_kernel] {}\n",
            damaged_line()
        ));
        assert_eq!(boot.said.lines(), Vec::<String>::new());
        // Where the lines are forwarded they are quoted, no more.
        let cap = Duration::from_secs(30);
        let said = |ran| timeout_reason(&[damaged_line()], cap, ran);
        assert!(said(false).starts_with(DISK_DAMAGED));
        assert!(said(true).starts_with("the guest agent did not answer"));
    }

    #[test]
    fn what_a_failed_boot_left_on_the_console_is_read() {
        let boot = Boot::new("");
        let (stderr, mut guest) = std::io::pipe().unwrap();
        use std::io::Write;
        guest.write_all(b"exec-agent boot: no git\n").unwrap();
        // The VM still runs: not for ever.
        boot.said
            .read_rest(stderr.try_clone().unwrap(), Duration::from_millis(300));
        assert_eq!(boot.said.lines(), ["exec-agent boot: no git"]);
        drop(guest);
        let t = std::time::Instant::now();
        boot.said.read_rest(stderr, Duration::from_secs(60));
        assert!(t.elapsed() < Duration::from_secs(30));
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
            exit_reason(&lines, Some(1), Some("sh")),
            "the VM exited (code 1) before its guest agent answered: Couldn't find or load libkrunfw.5.dylib; internal-boot-vm: configure_and_start_vm failed: krun_start_enter failed with code -2"
        );
        assert_eq!(
            exit_reason(&[], None, None),
            "the VM exited before its guest agent answered"
        );
        // The program itself is the reason, not what the VM logged last.
        assert_eq!(
            exit_reason(&lines, Some(127), Some("/no/such")),
            "\"/no/such\" was not found in the sandbox, or its interpreter was not (code 127)"
        );
        // On a directory root the program itself may have said so.
        assert!(exit_reason(&lines, Some(127), None).starts_with("the VM exited (code 127)"));
        assert_eq!(
            exit_reason(&lines, Some(126), Some("/tmp")),
            "\"/tmp\" cannot be run in the sandbox (code 126)"
        );
    }

    #[test]
    fn a_damaged_disk_is_named_with_the_way_out() {
        let said = |lines: &[String]| {
            let r = exit_reason(lines, Some(125), None);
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
            let r = exit_reason(&[lookup(OWN_DISK)], Some(code), Some("sh"));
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
        // A root of the user's, or a folder: no disk is the sandbox's own.
        let of = |d: &str, root| {
            let mut r = String::from("why");
            say_damaged_of(&mut r, &[lookup(d)], root);
            r
        };
        assert!(of(USERS_ROOT, Root::Users).contains("you gave as the sandbox's root"));
        for (d, root) in [
            ("vdb", Root::Users),
            ("vda", Root::Folder),
            ("vdb", Root::Folder),
        ] {
            assert!(of(d, root).contains("a disk mounted in the sandbox"), "{d}");
        }
        // On macOS and Linux no kernel is told of such a root.
        let mut r = String::from("why");
        say_damaged_of(&mut r, &[], Root::Users);
        assert_eq!(r.starts_with("a disk image can't be"), cfg!(unix), "{r}");
        assert!(r.contains("why"), "{r}");
        for root in [Root::Image, Root::Folder] {
            let mut r = String::from("why");
            say_damaged_of(&mut r, &[], root);
            assert_eq!(r, "why");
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
            timeout_reason(&lines, Duration::from_secs(30), false),
            "the guest agent did not answer within 30 s; the VM's last lines: mounted /agent; eth0 configured with IP 192.168.127.2"
        );
        assert_eq!(
            timeout_reason(&[], Duration::from_secs(30), false),
            "the guest agent did not answer within 30 s"
        );
    }
}
