//! The volume helper: a short-lived VM that works on the file system of a volume
//! without a sandbox (`docs/decisions/shared-volumes.md`, "The helper VM"). The
//! host never mounts such a file system and never reads it: someone else wrote it.
//!
//! It has no network, no shared folder and no channel to the host but its
//! console. Its root is a disk made for it here, with the guest agent of this
//! installation as the only program. Its other disks are private copies, so
//! whatever happens in it, the volume stays as it was. One that does not answer
//! in time is ended, and it ends with the process that started it.

use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::Duration;

use runtime_config::volume_helper::{Answer, Job, MAX_ANSWER};

use super::disk_boot::GUEST_AGENT;

const CPUS: u8 = 1;
const MEMORY_MB: u32 = 512;
/// How long a job may take that only reads and writes what describes the files.
const LIMIT: Duration = Duration::from_secs(10 * 60);
/// The same for a copy of all files.
const COPY_LIMIT: Duration = Duration::from_secs(2 * 60 * 60);

/// A disk image of the user's.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsersImage {
    pub path: PathBuf,
    pub format: String,
}

/// Copy `image` to the new file `to`, for the helper alone. Refused while a sandbox
/// writes to it.
pub fn copy_image(image: &UsersImage, to: &Path) -> Result<(), String> {
    let wanted = super::disk_locks::Image {
        path: image.path.clone(),
        format: image.format.clone(),
        readonly: true,
        volume: None,
        required: true,
    };
    let _locks = super::disk_locks::acquire(&[wanted], None)?;
    if !super::disk_locks::references(&image.path, &image.format).is_empty() {
        return Err(format!(
            "the disk image {} needs other files, so it cannot be copied: make one image \
             of them first",
            image.path.display()
        ));
    }
    nanosb_platform::sparse::copy_sparse(&image.path, to)
        .map(drop)
        .map_err(|e| format!("copy the disk image {}: {e}", image.path.display()))
}

/// Do `job` on the disk `volume` in a new VM, whose files go into the folder
/// `work`. The caller gives only disks that nothing else has open. `agent` is the
/// guest agent; `source`, a disk to copy from. The words of a refusal are the
/// guest's.
pub fn run(
    job: &Job,
    volume: &Path,
    source: Option<&UsersImage>,
    work: &Path,
    agent: &Path,
) -> Result<Answer, String> {
    let bytes = std::fs::metadata(volume)
        .map_err(|e| format!("{}: {e}", volume.display()))?
        .len();
    let root = work.join("boot.ext4");
    crate::disk_image::create_boot_disk(&root, agent, &[]).map_err(|e| e.to_string())?;
    let limit = match job {
        Job::Copy { .. } => COPY_LIMIT,
        _ => LIMIT,
    };
    let (vm, out) = imp::Vm::start(job, &root, volume, source, work)
        .map_err(|e| format!("start the volume helper: {e}"))?;
    let (tell, told) = mpsc::channel();
    std::thread::spawn(move || {
        // (Nobody listens any more when the time is over.)
        let _ = tell.send(read_answer(out));
    });
    match told.recv_timeout(limit) {
        Ok(Some(answer)) => {
            // It is over before anyone uses the disk again.
            drop(vm);
            runtime_config::mend_disk(volume, bytes)
                .map_err(|e| format!("{}: {e}", volume.display()))?;
            answer
        }
        Ok(None) => Err(format!(
            "the volume helper ended without an answer: {}",
            vm.last_words()
        )),
        Err(_) => Err(format!(
            "the volume helper was ended: it took longer than {} minutes",
            limit.as_secs() / 60
        )),
    }
}

/// The answer in what the helper writes; `None`: there is none.
fn read_answer(out: impl Read) -> Option<Result<Answer, String>> {
    let mut out = BufReader::new(out.take(MAX_ANSWER as u64));
    let mut line = Vec::new();
    loop {
        line.clear();
        if out.read_until(b'\n', &mut line).ok()? == 0 {
            return None;
        }
        if let Some(answer) = Answer::read(&line) {
            return Some(answer);
        }
    }
}

/// The guest's command line, with its disks as `volume` and `source` name them.
fn guest_argv(job: &Job, volume: &str, source: &str) -> Vec<String> {
    let mut argv: Vec<String> = [GUEST_AGENT, "volume", job.word(), "--disk", volume]
        .map(String::from)
        .to_vec();
    if let Job::Copy { fstype } = job {
        argv.extend(["--source", source, "--fstype", fstype].map(String::from));
    }
    argv
}

#[cfg(unix)]
mod imp {
    use super::*;
    use crate::runtime::{ffi, libkrun};
    use runtime_config::volume_helper::{SOURCE_BLOCK_ID, VOLUME_BLOCK_ID};
    use serde::{Deserialize, Serialize};
    use std::io::Write;
    use std::process::{Child, ChildStdout, Stdio};
    use std::sync::{Arc, Mutex};

    /// The word that makes this program the VM.
    pub const BOOT_WORD: &str = "internal-volume-vm";
    /// How much of the end of the VM's log is kept.
    const LOG_TAIL: usize = 4096;

    /// What that process gets on its stdin.
    #[derive(Serialize, Deserialize)]
    struct Request {
        root: String,
        /// Block id, path and format.
        disks: Vec<(String, String, String)>,
        argv: Vec<String>,
    }

    /// A running helper. It is gone when this is.
    pub struct Vm {
        child: Child,
        log: Arc<Mutex<Vec<u8>>>,
        logged: Option<std::thread::JoinHandle<()>>,
    }

    impl Vm {
        pub fn start(
            job: &Job,
            root: &Path,
            volume: &Path,
            source: Option<&UsersImage>,
            _work: &Path,
        ) -> Result<(Vm, ChildStdout), String> {
            // The process may open only these, by their real paths.
            let real = |p: &Path| {
                let real = p.canonicalize();
                real.map(|p| p.to_string_lossy().into_owned())
                    .map_err(|e| format!("{}: {e}", p.display()))
            };
            let mut disks = vec![(VOLUME_BLOCK_ID.into(), real(volume)?, "raw".into())];
            if let Some(s) = source {
                disks.push((SOURCE_BLOCK_ID.into(), real(&s.path)?, s.format.clone()));
            }
            let request = Request {
                root: real(root)?,
                disks,
                argv: guest_argv(
                    job,
                    &format!("serial:{VOLUME_BLOCK_ID}"),
                    &format!("serial:{SOURCE_BLOCK_ID}"),
                ),
            };
            let request = serde_json::to_vec(&request).map_err(|e| e.to_string())?;
            let mut child = libkrun::vm_command(BOOT_WORD)?
                .env_remove(libkrun::VM_LOCK_ENV)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .map_err(|e| e.to_string())?;
            let (stdin, out, err) = (child.stdin.take(), child.stdout.take(), child.stderr.take());
            let log = Arc::new(Mutex::new(Vec::new()));
            let mut vm = Vm {
                child,
                log: log.clone(),
                logged: None,
            };
            let (Some(mut stdin), Some(out), Some(mut err)) = (stdin, out, err) else {
                return Err("its pipes are missing".into());
            };
            stdin.write_all(&request).map_err(|e| e.to_string())?;
            drop(stdin);
            vm.logged = Some(std::thread::spawn(move || {
                let mut part = [0; 1024];
                while let Ok(n @ 1..) = err.read(&mut part) {
                    let mut log = log.lock().unwrap_or_else(|p| p.into_inner());
                    log.extend_from_slice(&part[..n]);
                    let over = log.len().saturating_sub(LOG_TAIL);
                    log.drain(..over);
                }
            }));
            Ok((vm, out))
        }

        /// The last line of its log. It has ended.
        pub fn last_words(mut self) -> String {
            self.end();
            if let Some(t) = self.logged.take() {
                let _ = t.join();
            }
            let log = self.log.lock().unwrap_or_else(|p| p.into_inner());
            let text = String::from_utf8_lossy(&log).into_owned();
            let last = text.lines().rfind(|l| !l.trim().is_empty());
            last.unwrap_or("it said nothing").to_string()
        }

        fn end(&mut self) {
            // SAFETY: plain system call; the child has a process group of its own
            // and is not reaped before the `wait` below.
            unsafe { libc::kill(-(self.child.id() as i32), libc::SIGKILL) };
            let _ = self.child.wait();
        }
    }

    impl Drop for Vm {
        fn drop(&mut self) {
            self.end();
        }
    }

    /// The VM process: never returns.
    pub fn boot() -> ! {
        let e = match configure_and_enter() {
            Ok(()) => "the VM did not start".to_string(),
            Err(e) => e,
        };
        eprintln!("{BOOT_WORD}: {e}");
        std::process::exit(1);
    }

    fn configure_and_enter() -> Result<(), String> {
        let request: Request =
            serde_json::from_reader(std::io::stdin().lock()).map_err(|e| e.to_string())?;
        libkrun::bind_to_owner()?;
        #[cfg(target_os = "macos")]
        crate::runtime::sandbox::VmSandboxPaths::from_parts(
            &request.root,
            request
                .disks
                .iter()
                .map(|(_, path, _)| (path.clone(), false)),
            libkrun::firmware_read_dirs(),
            std::iter::empty(),
        )
        .apply();
        libkrun::preload_libkrunfw();
        let _ = ffi::init_log(ffi::KRUN_LOG_TARGET_DEFAULT, ffi::KRUN_LOG_LEVEL_WARN);

        let ctx = ffi::create_ctx()?;
        ffi::set_vm_config(ctx, CPUS, MEMORY_MB)?;
        ffi::add_disk(ctx, "nsb-boot", &request.root, "raw", false)?;
        // No folder of the host is the root: the first disk is.
        ffi::set_root_disk_remount(ctx, "/dev/vda", "ext4")?;
        for (id, path, format) in &request.disks {
            ffi::add_disk(ctx, id, path, format, false)?;
        }
        // Without a network device libkrun would give the guest the host's network
        // through this one.
        ffi::disable_implicit_vsock(ctx)?;
        ffi::disable_implicit_console(ctx)?;
        ffi::add_virtio_console_default(ctx, -1, 1, 2)?;
        let (program, args) = request.argv.split_first().ok_or("no program")?;
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        ffi::set_exec(
            ctx,
            program,
            &args,
            Some(&["PATH=/".into(), "HOME=/".into()]),
        )?;
        ffi::start_enter(ctx)
    }
}

/// Become the helper's VM when this process was started as that. First in `main`,
/// before any thread.
#[cfg(unix)]
pub fn boot_if_asked() {
    if std::env::args_os()
        .nth(1)
        .is_some_and(|a| a == imp::BOOT_WORD)
    {
        imp::boot();
    }
}

#[cfg(windows)]
mod imp {
    use super::*;
    use nanosb_win_vmm::{Disk, VmCommand, VmHandle, VmSpec};
    use std::process::{ChildStdout, Stdio};

    /// A running helper. It is gone when this is.
    pub struct Vm {
        handle: VmHandle,
        /// Keeps an update from replacing the files it runs from.
        _support_files: Option<std::fs::File>,
    }

    impl Vm {
        pub fn start(
            job: &Job,
            root: &Path,
            volume: &Path,
            source: Option<&UsersImage>,
            work: &Path,
        ) -> Result<(Vm, ChildStdout), String> {
            if let Some(missing) = crate::runtime::missing_support_files() {
                return Err(missing);
            }
            let support_files = crate::runtime::hold_support_files();
            // The disks come in this order after the root.
            let argv = guest_argv(job, "/dev/vdb", "/dev/vdc");
            let mut spec = VmSpec::new(root, argv, work.join("vm"));
            spec.cpus = CPUS;
            spec.memory_mib = MEMORY_MB;
            spec.disks = vec![Disk::raw(volume, false)];
            if let Some(s) = source {
                spec.disks.push(Disk {
                    format: s.format.parse().map_err(|e| format!("{e}"))?,
                    ..Disk::raw(&s.path, false)
                });
            }
            spec.deps_dir = Some(crate::runtime::support_dir());
            let exe = std::env::current_exe().map_err(|e| e.to_string())?;
            let mut handle = VmCommand::new(spec)
                .boot_exe(exe)
                .stdin(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .map_err(|e| e.to_string())?;
            let out = handle.take_stdout().ok_or("its output is missing")?;
            let vm = Vm {
                handle,
                _support_files: support_files,
            };
            Ok((vm, out))
        }

        /// How it ended.
        pub fn last_words(mut self) -> String {
            match self.handle.wait() {
                Ok(code) => format!("exit code {code}"),
                Err(e) => e.to_string(),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use runtime_config::volume_helper::SecretFiles;

    #[test]
    fn an_answer_is_found_among_other_lines() {
        let said = format!("Couldn't x\n{}more", Answer::Done.line().unwrap());
        assert_eq!(read_answer(said.as_bytes()), Some(Ok(Answer::Done)));
        for none in ["", "nothing\n", "nanosb-volume-"] {
            assert_eq!(read_answer(none.as_bytes()), None);
        }
    }

    /// A guest that writes without end is not read without end, and what is cut
    /// off is no answer.
    #[test]
    fn what_the_guest_says_is_bounded() {
        assert_eq!(read_answer(std::io::repeat(b'x')), None);
        assert_eq!(read_answer(std::io::repeat(b'\n')), None);
        let long = Answer::Secrets(SecretFiles {
            paths: vec!["a".repeat(MAX_ANSWER)],
            more: false,
        });
        let line = long.line().unwrap();
        assert!(read_answer(line.as_bytes()).unwrap().is_err());
    }

    #[test]
    fn command_lines() {
        assert_eq!(
            guest_argv(&Job::Clean, "a", "b"),
            [GUEST_AGENT, "volume", "clean", "--disk", "a"]
        );
        let copy = Job::Copy {
            fstype: "xfs".into(),
        };
        assert_eq!(
            guest_argv(&copy, "a", "b")[2..],
            ["copy", "--disk", "a", "--source", "b", "--fstype", "xfs"]
        );
    }

    #[test]
    fn an_image_in_use_or_with_other_files_is_not_copied() {
        let d = tempfile::tempdir().unwrap();
        let image = UsersImage {
            path: d.path().join("i"),
            format: "raw".into(),
        };
        std::fs::write(&image.path, "disk").unwrap();
        let to = d.path().join("copy");
        copy_image(&image, &to).unwrap();
        assert_eq!(std::fs::read(&to).unwrap(), b"disk");
        std::fs::remove_file(&to).unwrap();
        #[cfg(unix)]
        {
            let writer = nanosb_platform::sys::try_lock_exclusive(&image.path).unwrap();
            let e = copy_image(&image, &to).unwrap_err();
            assert!(e.contains("in use"), "{e}");
            drop(writer);
        }
        let mut head = vec![0u8; 512];
        head[..4].copy_from_slice(b"QFI\xfb");
        head[4..8].copy_from_slice(&3u32.to_be_bytes());
        head[8..16].copy_from_slice(&200u64.to_be_bytes());
        head[16..20].copy_from_slice(&1u32.to_be_bytes());
        head[200] = b'i';
        let based = UsersImage {
            path: d.path().join("q"),
            format: "qcow2".into(),
        };
        std::fs::write(&based.path, head).unwrap();
        let e = copy_image(&based, &to).unwrap_err();
        assert!(e.contains("needs other files"), "{e}");
        assert!(!to.exists());
    }
}
