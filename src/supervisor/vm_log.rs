//! The VM subprocess's last log lines, kept in memory so a supervisor can say
//! why its VM exited during boot (the `state.json` `failure` reason) in every
//! front door — the local CLI/TUI/desktop and the cloud node agent / shim,
//! whose supervisor log may live elsewhere.
//!
//! The runtime forwards the VM's stderr/stdout into `tracing` as
//! `[vm-<id>] <line>` / `[vm-<id>-stdout] <line>`; [`VmLogTail`] is a
//! `tracing` layer that keeps the last [`KEEP`] such lines.

use std::collections::VecDeque;
use std::fmt;
use std::sync::Mutex;

use nanosb_host::supervisor::DISK_DAMAGED;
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
    let mut tail = TAIL.lock().unwrap_or_else(|e| e.into_inner());
    if tail.len() == KEEP {
        tail.pop_front();
    }
    // Quoted in `state.json` and shown in terminals.
    tail.push_back(super::guest_text::clean(line));
}

/// The VM's last log lines, oldest first.
pub fn tail() -> Vec<String> {
    TAIL.lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .cloned()
        .collect()
}

/// Whether the VM's `lines` say that the sandbox's writable disk is damaged:
/// the guest kernel found an error in it, or can't mount it. A host that
/// can't read or write the disk (it is full) is another matter.
fn disk_damaged(lines: &[String]) -> bool {
    let any = |f: &dyn Fn(&str) -> bool| lines.iter().any(|l| f(l));
    let unmountable = |l: &str| {
        l.contains("on /.nanosb/rw:")
            && [
                "Structure needs cleaning",
                "Invalid argument",
                "Bad message",
            ]
            .iter()
            .any(|e| l.contains(e))
    };
    any(&|l| l.contains("EXT4-fs error") || unmountable(l))
        && !any(&|l| l.contains("I/O error") || l.contains("No space left"))
}

/// Why the boot failed when the VM exited before its guest exec agent
/// answered: that, the exit code when known, and the VM's last
/// [`QUOTED`] lines.
pub fn exit_reason(lines: &[String], exit_code: Option<i32>) -> String {
    let mut reason = match exit_code {
        Some(code) => format!("the VM exited (code {code}) before its guest agent answered"),
        None => "the VM exited before its guest agent answered".to_string(),
    };
    let quoted = &lines[lines.len().saturating_sub(QUOTED)..];
    if !quoted.is_empty() {
        reason.push_str(": ");
        reason.push_str(&quoted.join("; "));
    }
    say_damaged(&mut reason, lines);
    reason
}

fn say_damaged(reason: &mut String, lines: &[String]) {
    if disk_damaged(lines) {
        *reason = format!("{DISK_DAMAGED} ({reason})");
    }
}

/// Why the boot failed when the VM ran but its guest exec agent did not
/// answer within `cap`: that, and the VM's last [`QUOTED`] lines.
pub fn timeout_reason(lines: &[String], cap: std::time::Duration) -> String {
    let mut reason = format!("the guest agent did not answer within {} s", cap.as_secs());
    let quoted = &lines[lines.len().saturating_sub(QUOTED)..];
    if !quoted.is_empty() {
        reason.push_str("; the VM's last lines: ");
        reason.push_str(&quoted.join("; "));
    }
    say_damaged(&mut reason, lines);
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
            exit_reason(&lines, Some(1)),
            "the VM exited (code 1) before its guest agent answered: Couldn't find or load libkrunfw.5.dylib; internal-boot-vm: configure_and_start_vm failed: krun_start_enter failed with code -2"
        );
        assert_eq!(
            exit_reason(&[], None),
            "the VM exited before its guest agent answered"
        );
    }

    #[test]
    fn a_damaged_disk_is_named_with_the_way_out() {
        let said = |lines: &[&str]| {
            let lines: Vec<String> = lines.iter().map(|l| l.to_string()).collect();
            let r = exit_reason(&lines, Some(125));
            assert!(r.contains(&lines[0]), "{r}");
            r.starts_with("the sandbox's disk is damaged: remove the sandbox and create it again (")
        };
        assert!(said(&[
            "EXT4-fs error (device vdc): ext4_lookup:1821: inode #2: deleted inode referenced"
        ]));
        assert!(said(&["exec-agent: boot: mount /dev/vdc on /.nanosb/rw: Structure needs cleaning (os error 117)"]));
        assert!(!said(&[
            "exec-agent: boot: mount /dev/vdb on /.nanosb/lower: Invalid argument (os error 22)"
        ]));
        // The host could not read or write it.
        assert!(!said(&[
            "I/O error, dev vdc, sector 8",
            "EXT4-fs error (device vdc): bad"
        ]));
    }

    #[test]
    fn a_guest_that_never_answers_is_reported_with_the_vms_last_lines() {
        let lines: Vec<String> = ["mounted /agent", "eth0 configured with IP 192.168.127.2"]
            .map(String::from)
            .to_vec();
        assert_eq!(
            timeout_reason(&lines, std::time::Duration::from_secs(30)),
            "the guest agent did not answer within 30 s; the VM's last lines: mounted /agent; eth0 configured with IP 192.168.127.2"
        );
        assert_eq!(
            timeout_reason(&[], std::time::Duration::from_secs(30)),
            "the guest agent did not answer within 30 s"
        );
    }
}
