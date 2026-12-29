//! `exec-agent volume JOB --disk DEV [--source DEV --fstype TYPE]`: the only
//! program of the volume helper (`runtime_config::volume_helper`), a VM without
//! a network whose disks are private copies. It mounts them, does one job, takes
//! the volume out again, so that all of it is on its disk, and says how it went
//! on its stdout. Then it waits for the host to end the VM: what a process writes
//! to the console can be lost when the VM ends by itself.

use std::fs::File;
use std::io::{self, Write};
use std::os::fd::AsRawFd;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use exec_agent::secret_files::{looks_secret, skipped};
use runtime_config::volume_helper::{Answer, SecretFiles, MAX_PATHS, MAX_PATH_BYTES};

/// Folders of the boot disk that are there to mount something on.
const VOLUME: &str = "/.nanosb/rw";
const SOURCE: &str = "/.nanosb/lower";

/// `_IOWR('X', 121, struct fstrim_range)`
const FITRIM: u32 = 0xC018_5879;
/// `_IOW('f', 16, __u64)`
const EXT4_IOC_RESIZE_FS: u32 = 0x4008_6610;

/// Never returns.
pub fn main(args: &[String]) -> ! {
    let answer = Args::parse(args)
        .and_then(|a| run(&a))
        .unwrap_or_else(|e| Answer::Failed(e.replace(&format!("{SOURCE}/"), "")));
    let said = answer
        .line()
        .and_then(|l| {
            io::stdout()
                .write_all(l.as_bytes())
                .map_err(|e| e.to_string())
        })
        .and_then(|()| io::stdout().flush().map_err(|e| e.to_string()));
    if let Err(e) = said {
        crate::diag(&format!("exec-agent volume: {e}"));
        std::process::exit(1);
    }
    loop {
        // SAFETY: no arguments.
        unsafe { libc::pause() };
    }
}

#[derive(Debug, Default, PartialEq, Eq)]
struct Args {
    job: String,
    disk: String,
    source: Option<String>,
    fstype: Option<String>,
}

impl Args {
    fn parse(args: &[String]) -> Result<Self, String> {
        let mut out = Args::default();
        let mut it = args.iter();
        out.job = it.next().ok_or("which job?")?.clone();
        while let Some(a) = it.next() {
            let value = it.next().ok_or_else(|| format!("{a} needs a value"))?;
            match a.as_str() {
                "--disk" => out.disk = value.clone(),
                "--source" => out.source = Some(value.clone()),
                "--fstype" => out.fstype = Some(value.clone()),
                other => return Err(format!("unknown argument {other:?}")),
            }
        }
        match out.disk.is_empty() {
            true => Err("--disk is missing".into()),
            false => Ok(out),
        }
    }
}

fn run(a: &Args) -> Result<Answer, String> {
    let device = |spec: &str| crate::boot::resolve_device(spec, Path::new("/sys/block"));
    let disk = device(&a.disk)?;
    let reads = a.job == "secrets";
    let volume = Mounted::new(&disk, VOLUME, "ext4", reads)?;
    let done = match a.job.as_str() {
        "secrets" => secrets(Path::new(VOLUME))
            .map(Answer::Secrets)
            .map_err(|e| format!("look through the volume: {e}")),
        "clean" => trim(VOLUME).map(|()| Answer::Done),
        "grow" => grow(VOLUME, &disk).map(|()| Answer::Done),
        "copy" => match (&a.source, &a.fstype) {
            (Some(source), Some(fstype)) => copy(&device(source)?, fstype).map(|()| Answer::Done),
            _ => Err("copy needs --source and --fstype".into()),
        },
        other => Err(format!("unknown job {other:?}")),
    };
    // Also after a failure, whose reason says more than what follows from it.
    let ended = volume.end();
    let answer = done?;
    ended?;
    Ok(answer)
}

/// A disk that is mounted.
struct Mounted {
    device: String,
    at: &'static str,
}

impl Mounted {
    /// Mount `device`. `readonly` keeps its files as they are; its journal is
    /// replayed all the same, as the device can be written.
    fn new(device: &str, at: &'static str, fstype: &str, readonly: bool) -> Result<Self, String> {
        let c = |s: &str| std::ffi::CString::new(s).map_err(|e| e.to_string());
        let (source, target, kind) = (c(device)?, c(at)?, c(fstype)?);
        let mut flags = libc::MS_NODEV | libc::MS_NOSUID | libc::MS_NOEXEC;
        if readonly {
            flags |= libc::MS_RDONLY;
        }
        // SAFETY: the strings end with NUL; there is no data.
        let rc = unsafe {
            libc::mount(
                source.as_ptr(),
                target.as_ptr(),
                kind.as_ptr(),
                flags,
                std::ptr::null(),
            )
        };
        let mounted = Mounted {
            device: device.into(),
            at,
        };
        match rc {
            0 => mounted.sound().map(|()| mounted),
            _ => {
                let e = io::Error::last_os_error();
                let why = kernel_said(device).unwrap_or_else(|| e.to_string());
                Err(format!(
                    "the {fstype} file system on the disk cannot be used: {why}"
                ))
            }
        }
    }

    /// Fail when the kernel has found the file system damaged, now or at an
    /// earlier use. Only ext4 says so.
    fn sound(&self) -> Result<(), String> {
        let name = self.device.trim_start_matches("/dev/");
        let file = format!("/sys/fs/ext4/{name}/errors_count");
        let errors = match std::fs::read_to_string(&file) {
            Ok(text) => text.trim().to_string(),
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(format!("{file}: {e}")),
        };
        match errors.as_str() {
            "0" => Ok(()),
            n => Err(format!(
                "the file system is damaged: the kernel has found {n} error(s) in it"
            )),
        }
    }

    /// Write everything to the disk and take the file system out.
    fn end(self) -> Result<(), String> {
        let sound = sync(self.at).and_then(|()| self.sound());
        let target = std::ffi::CString::new(self.at).map_err(|e| e.to_string())?;
        // SAFETY: the string ends with NUL.
        if unsafe { libc::umount2(target.as_ptr(), 0) } != 0 {
            let e = io::Error::last_os_error();
            return sound.and(Err(format!("unmount the disk: {e}")));
        }
        sound?;
        File::open(&self.device)
            .and_then(|d| d.sync_all())
            .map_err(|e| format!("write the disk: {e}"))
    }
}

/// What the kernel's log says last about the disk `device`. An error number alone
/// is the same for most kinds of damage.
fn kernel_said(device: &str) -> Option<String> {
    /// `SYSLOG_ACTION_READ_ALL`
    const READ_ALL: libc::c_int = 3;
    let mut log = vec![0u8; 64 * 1024];
    // SAFETY: `log` is writable for the length given.
    let n = unsafe { libc::klogctl(READ_ALL, log.as_mut_ptr().cast(), log.len() as _) };
    log.truncate(usize::try_from(n).ok()?);
    let about = format!("({}): ", device.trim_start_matches("/dev/"));
    let log = String::from_utf8_lossy(&log);
    let line = log.lines().rfind(|l| l.contains(&about))?;
    Some(line.split_once(&about)?.1.to_string())
}

fn sync(at: &str) -> Result<(), String> {
    let dir = File::open(at).map_err(|e| format!("{at}: {e}"))?;
    // SAFETY: the descriptor is open for the call.
    match unsafe { libc::syncfs(dir.as_raw_fd()) } {
        0 => Ok(()),
        _ => Err(format!(
            "write the file system: {}",
            io::Error::last_os_error()
        )),
    }
}

/// The files below `root` that look like secrets, sorted.
fn secrets(root: &Path) -> io::Result<SecretFiles> {
    let mut found = SecretFiles::default();
    let mut folders = vec![PathBuf::new()];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(root.join(&folder))? {
            let entry = entry?;
            let kind = entry.file_type()?;
            let path = folder.join(entry.file_name());
            if kind.is_dir() {
                if !skipped(entry.file_name().as_bytes()) {
                    folders.push(path);
                }
            } else if kind.is_file() && looks_secret(path.as_os_str().as_bytes()) {
                if found.paths.len() == MAX_PATHS {
                    found.more = true;
                    return Ok(sorted(found));
                }
                found.paths.push(shown(path.as_os_str().as_bytes()));
            }
        }
    }
    Ok(sorted(found))
}

fn sorted(mut found: SecretFiles) -> SecretFiles {
    found.paths.sort();
    found
}

/// `path` as text, its end left out when it is too long.
fn shown(path: &[u8]) -> String {
    match path.get(..MAX_PATH_BYTES) {
        Some(start) if path.len() > MAX_PATH_BYTES => {
            format!("{}…", String::from_utf8_lossy(start))
        }
        _ => String::from_utf8_lossy(path).into_owned(),
    }
}

/// Free the blocks that no file uses.
fn trim(at: &str) -> Result<(), String> {
    #[repr(C)]
    struct Range {
        start: u64,
        len: u64,
        min_len: u64,
    }
    let dir = File::open(at).map_err(|e| format!("{at}: {e}"))?;
    // What the last commit deleted is free only once it is on the disk.
    sync(at)?;
    let mut all = Range {
        start: 0,
        len: u64::MAX,
        min_len: 0,
    };
    // SAFETY: the descriptor is open, and the call reads and writes one `Range`.
    match unsafe { libc::ioctl(dir.as_raw_fd(), FITRIM as _, &mut all) } {
        0 => Ok(()),
        _ => Err(format!(
            "free the unused blocks: {}",
            io::Error::last_os_error()
        )),
    }
}

/// Make the ext4 file system at `at` as large as its `device`.
fn grow(at: &str, device: &str) -> Result<(), String> {
    use std::io::Seek;
    let size = |fs: &File| -> Result<(u64, u64), String> {
        let mut s = std::mem::MaybeUninit::<libc::statfs>::zeroed();
        // SAFETY: the descriptor is open; the call only writes to `s`, of which
        // zeroed is a value.
        let s = unsafe {
            if libc::fstatfs(fs.as_raw_fd(), s.as_mut_ptr()) != 0 {
                return Err(format!("look at it: {}", io::Error::last_os_error()));
            }
            s.assume_init()
        };
        Ok((s.f_bsize as u64, s.f_blocks))
    };
    let dir = File::open(at).map_err(|e| format!("{at}: {e}"))?;
    let bytes = File::open(device)
        .and_then(|mut d| d.seek(io::SeekFrom::End(0)))
        .map_err(|e| format!("{device}: {e}"))?;
    let (block, before) = size(&dir)?;
    let blocks: u64 = bytes / block.max(1);
    // SAFETY: the descriptor is open, and the call reads one `u64`.
    if unsafe { libc::ioctl(dir.as_raw_fd(), EXT4_IOC_RESIZE_FS as _, &blocks) } != 0 {
        return Err(format!(
            "make the file system larger: {}",
            io::Error::last_os_error()
        ));
    }
    let after = size(&dir)?.1;
    match after > before {
        true => Ok(()),
        false => Err(format!(
            "the file system did not become larger than {before} blocks"
        )),
    }
}

/// Copy what the disk `source` holds into the volume.
fn copy(source: &str, fstype: &str) -> Result<(), String> {
    let from = Mounted::new(source, SOURCE, fstype, true)?;
    crate::volume::copy_all(Path::new(SOURCE), Path::new(VOLUME))
        .map_err(|e| format!("copy the files: {e}"))?;
    from.sound()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arguments() {
        let parse = |a: &[&str]| {
            let a: Vec<String> = a.iter().map(|s| s.to_string()).collect();
            Args::parse(&a)
        };
        let a = parse(&[
            "copy", "--disk", "/dev/b", "--source", "/dev/c", "--fstype", "xfs",
        ]);
        assert_eq!(
            a.unwrap(),
            Args {
                job: "copy".into(),
                disk: "/dev/b".into(),
                source: Some("/dev/c".into()),
                fstype: Some("xfs".into()),
            }
        );
        for bad in [
            &[][..],
            &["clean"],
            &["clean", "--disk"],
            &["clean", "--what", "x"],
        ] {
            assert!(parse(bad).is_err(), "{bad:?}");
        }
    }

    struct Dir(PathBuf);

    impl Dir {
        fn new(name: &str) -> Dir {
            let dir = std::env::temp_dir().join(format!("nsb-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Dir(dir)
        }

        fn file(&self, path: &str) {
            let path = self.0.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, "x").unwrap();
        }
    }

    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn secrets_are_listed_by_name_and_not_without_end() {
        let d = Dir::new("secrets");
        for f in [
            "shop/.env",
            ".ssh/id_rsa",
            ".ssh/id_rsa.pub",
            "shop/node_modules/x/.env",
            "readme",
        ] {
            d.file(f);
        }
        // Neither a folder nor a link is a file with a secret.
        std::fs::create_dir(d.0.join(".netrc")).unwrap();
        std::os::unix::fs::symlink("/etc/passwd", d.0.join(".pgpass")).unwrap();
        std::os::unix::fs::symlink("/", d.0.join("all")).unwrap();
        let found = secrets(&d.0).unwrap();
        assert_eq!(found.paths, [".ssh/id_rsa", "shop/.env"]);
        assert!(!found.more);

        for n in 0..=MAX_PATHS {
            d.file(&format!("many/{n}.pem"));
        }
        let found = secrets(&d.0).unwrap();
        assert!(found.more && found.paths.len() == MAX_PATHS);
        assert_eq!(shown(&[b'a'; MAX_PATH_BYTES]).len(), MAX_PATH_BYTES);
        assert!(shown(&[0xff; MAX_PATH_BYTES + 1]).ends_with('…'));
    }

    #[test]
    fn all_is_copied_or_the_reason_is_named() {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let (from, to) = (Dir::new("copy-from"), Dir::new("copy-to"));
        from.file("a/b");
        from.file("lost+found/piece");
        std::fs::create_dir(to.0.join("lost+found")).unwrap();
        std::fs::hard_link(from.0.join("a/b"), from.0.join("c")).unwrap();
        std::os::unix::fs::symlink("../../etc", from.0.join("a/link")).unwrap();
        std::fs::set_permissions(from.0.join("a/b"), PermissionsExt::from_mode(0o4750)).unwrap();
        crate::volume::copy_all(&from.0, &to.0).unwrap();
        let look = |d: &Dir, p: &str| {
            let m = std::fs::symlink_metadata(d.0.join(p)).unwrap();
            (m.mode(), m.uid(), m.gid(), m.mtime(), m.mtime_nsec())
        };
        for p in ["", "a", "a/b", "a/link", "c", "lost+found/piece"] {
            assert_eq!(look(&from, p), look(&to, p), "{p}");
        }
        let ino = |p: &str| std::fs::metadata(to.0.join(p)).unwrap().ino();
        assert_eq!(ino("a/b"), ino("c"));
        assert_eq!(
            std::fs::read_link(to.0.join("a/link")).unwrap(),
            Path::new("../../etc")
        );

        let (from, to) = (Dir::new("copy-odd"), Dir::new("copy-odd-to"));
        let _socket = std::os::unix::net::UnixListener::bind(from.0.join("s")).unwrap();
        let e = crate::volume::copy_all(&from.0, &to.0).unwrap_err();
        assert!(e.to_string().contains("/s: it is a device"), "{e}");
    }
}
