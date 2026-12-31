//! Locks on the user's disk images (`Mount.disk_image`, a `disk_image` root)
//! for the life of the VM that has them.
//!
//! A disk image holds a file system for one machine. Two VMs that write to one
//! image destroy it, and one that only reads while another writes sees garbage.
//! So a writable image is locked for its VM alone, a read-only one together
//! with other readers, and a start that finds it locked otherwise is refused.
//!
//! On macOS and Linux the lock (`flock`) is on the image file itself: it is
//! advisory, so nothing else is kept from the file, and it holds for every
//! path, hard link and nanosandbox home. The VM process inherits it, so it lasts
//! exactly as long as the VM, also when its supervisor is killed.
//!
//! On Windows, and on a Windows share (SMB) from any system, a lock keeps others from
//! reading the file, the VM too, which opens it by itself. There the lock is on a file
//! of its own under the nanosandbox home (`locks/disks`), named after the image's path.

use std::fs::{File, TryLockError};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// How long a start waits for the VM of a sandbox that is just stopping.
const WAIT: Duration = Duration::from_secs(3);

/// How deep backing files are followed.
pub(super) const MAX_CHAIN: usize = 16;

/// An image a VM gets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Image {
    pub path: PathBuf,
    pub format: String,
    pub readonly: bool,
    /// The shared volume it is the disk of.
    pub volume: Option<String>,
    /// The sandbox must not run without its lock (`Mount::required`).
    pub required: bool,
}

/// The locks of one VM.
#[derive(Debug, Default)]
pub struct DiskLocks {
    pub files: Vec<File>,
    /// Images that could not be locked, for the user.
    pub notices: Vec<String>,
}

/// Lock the images of the sandbox whose directory is `own_dir`, or has it, or say which one
/// is in use, and by whom.
pub fn acquire(images: &[Image], own_dir: Option<&Path>) -> Result<DiskLocks, String> {
    acquire_within(images, own_dir, WAIT)
}

fn acquire_within(
    images: &[Image],
    own_dir: Option<&Path>,
    wait: Duration,
) -> Result<DiskLocks, String> {
    let mut locks = DiskLocks::default();
    let deadline = Instant::now() + wait;
    let mut folders = Vec::new();
    for image in images.iter().filter(|i| !i.readonly) {
        let (what, instead) = match &image.volume {
            Some(name) => (format!("the volume '{name}'"), READ_OR_COPY),
            None if image.required => {
                if let Some(name) = own_volume(image, &image.path) {
                    return Err(by_name(&image.path, &name));
                }
                (format!("the disk {}", image.path.display()), "")
            }
            None => continue,
        };
        // Its lock file is beside it, and there is one for a folder.
        let folder = image.path.parent().map(identity);
        if folders.contains(&folder) {
            return Err(format!(
                "{what} lies in one folder with another disk of this sandbox that must be \
                 locked: each needs a folder of its own"
            ));
        }
        folders.push(folder);
        let file = lock_volume(&what, instead, &image.path, deadline)?;
        if image.volume.is_some() {
            if let Some(bytes) = runtime_config::shared_volume_bytes(&image.path) {
                runtime_config::mend_disk(&image.path, bytes)
                    .map_err(|e| format!("{what}: {e}"))?;
            }
        }
        locks.files.push(file);
    }
    let mut wanted: Vec<(PathBuf, bool, bool)> = Vec::new();
    let mut seen = Vec::new();
    for image in images {
        for (n, path) in chain(&image.path, &image.format).into_iter().enumerate() {
            if let Some(name) = own_volume(image, &path) {
                return Err(by_name(&path, &name));
            }
            // Only the image itself is written, not what it is based on.
            let exclusive = n == 0 && !image.readonly;
            let path = path.canonicalize().unwrap_or(path);
            let id = identity(&path);
            match seen.iter().position(|s| *s == id) {
                Some(n) if exclusive || wanted[n].1 => return Err(twice(&path)),
                Some(_) => {}
                None => {
                    seen.push(id);
                    wanted.push((path, exclusive, image.required));
                }
            }
        }
    }
    for (path, exclusive, required) in wanted {
        loop {
            match try_lock(&path, exclusive) {
                Ok(file) => locks.files.push(file),
                Err(TryLockError::WouldBlock) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(50));
                    continue;
                }
                Err(TryLockError::WouldBlock) => return Err(in_use(&path, exclusive, own_dir)),
                Err(TryLockError::Error(e)) if required => {
                    return Err(format!(
                        "the disk {} cannot be locked, so it is not used: {e}",
                        path.display()
                    ))
                }
                Err(TryLockError::Error(e)) => locks.notices.push(format!(
                    "the disk image {} cannot be locked ({e}): make sure that no other sandbox \
                     uses it at the same time, or it can be damaged",
                    path.display()
                )),
            }
            break;
        }
    }
    Ok(locks)
}

/// The shared volume that `path`, a file of `image`, belongs to when it is not
/// attached as that volume. Its writer would go without the volume's lock, so
/// a restore could take the disk away under it.
fn own_volume(image: &Image, path: &Path) -> Option<String> {
    if image.volume.is_some() {
        return None;
    }
    runtime_config::shared_volume_of(&path.canonicalize().ok()?)
}

fn by_name(path: &Path, name: &str) -> String {
    format!(
        "{} is the disk of the shared volume '{name}': attach the volume by its name",
        path.display()
    )
}

/// What else can be done with a shared volume in use.
const READ_OR_COPY: &str = ", attach it read-only, or use a copy";

/// Take the right to write to the volume `what` with this `disk`. Unlike for the
/// user's own images there is no going on without it.
fn lock_volume(what: &str, instead: &str, disk: &Path, deadline: Instant) -> Result<File, String> {
    let path = disk.with_file_name(runtime_config::VOLUME_LOCK_FILE);
    let change = disk.with_file_name(runtime_config::VOLUME_CHANGE_LOCK_FILE);
    // The host may still be saving it after the last sandbox: that can take
    // long where a version is a whole copy, but it ends.
    let saving = || nanosb_platform::sys::is_locked(&change).unwrap_or(false);
    loop {
        match nanosb_platform::sys::try_lock_exclusive(&path) {
            // With the lock: from here on nobody can set a hold.
            Ok(Some(file)) => {
                return match runtime_config::volume_hold(disk) {
                    Some(reason) => Err(format!("{what} is held: {reason}")),
                    None => Ok(file),
                }
            }
            Ok(None) if Instant::now() < deadline || saving() => {
                std::thread::sleep(Duration::from_millis(50))
            }
            Ok(None) => {
                return Err(format!(
                    "{what} is in use by another sandbox. Only one can write to it: \
                     stop that one first{instead}"
                ))
            }
            Err(e) => {
                return Err(format!(
                    "{what} cannot be locked, so it is not used: {}",
                    nanosb_platform::sys::no_lock(&path, &e)
                ))
            }
        }
    }
}

/// What tells one file from another: not its path, as a file can have several names.
#[derive(Debug, PartialEq, Eq)]
enum Identity {
    #[cfg(unix)]
    Inode(u64, u64),
    Path(PathBuf),
}

fn identity(path: &Path) -> Identity {
    #[cfg(unix)]
    if let Ok(m) = std::fs::metadata(path) {
        use std::os::unix::fs::MetadataExt;
        return Identity::Inode(m.dev(), m.ino());
    }
    Identity::Path(path.to_path_buf())
}

fn twice(path: &Path) -> String {
    format!(
        "the disk image {} is used twice in this sandbox, at least once writable",
        path.display()
    )
}

fn in_use(path: &Path, exclusive: bool, own_dir: Option<&Path>) -> String {
    let home = nanosb_platform::sys::nanosb_home();
    let who = match users_of(&home.join("sandboxes"), path, own_dir).as_slice() {
        [] => "another sandbox".to_string(),
        names => format!("the sandbox {}", names.join(", ")),
    };
    let how = if exclusive {
        "Only one sandbox can write to it"
    } else {
        "That one writes to it"
    };
    format!(
        "the disk image {} is in use by {who}. {how}: stop the other one first, or use a copy",
        path.display()
    )
}

/// The active sandboxes that have the image, from their files.
fn users_of(sandboxes: &Path, image: &Path, own_dir: Option<&Path>) -> Vec<String> {
    let json = |p: PathBuf| -> Option<serde_json::Value> {
        serde_json::from_str(&std::fs::read_to_string(p).ok()?).ok()
    };
    let image = identity(image);
    let own_dir = own_dir.and_then(|d| d.canonicalize().ok());
    let mut names: Vec<String> = std::fs::read_dir(sandboxes)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|dir| {
            let own = own_dir.as_ref().zip(dir.canonicalize().ok());
            !own.is_some_and(|(own, dir)| own.starts_with(dir))
        })
        .filter(|dir| {
            let state = json(dir.join("state.json"));
            let state = state.as_ref().and_then(|s| s["state"].as_str());
            matches!(state, Some("running" | "starting"))
        })
        .filter(|dir| {
            let Some(config) = json(dir.join("config.json")) else {
                return false;
            };
            let mounts = config["mounts"].as_array().into_iter().flatten();
            let mut disks: Vec<_> = mounts
                .map(|m| (&m["host_path"], &m["disk_image"]))
                .collect();
            let root = &config["rootfs"];
            let raw = "raw".into();
            if root["source"] == "disk_image" {
                let format = Some(&root["format"]).filter(|f| f.is_string());
                disks.push((&root["path"], format.unwrap_or(&raw)));
            }
            disks.iter().any(|(path, format)| {
                let (Some(path), Some(format)) = (path.as_str(), format.as_str()) else {
                    return false;
                };
                let mut files = chain(Path::new(path), format).into_iter();
                files.any(|p| identity(&p.canonicalize().unwrap_or(p)) == image)
            })
        })
        .filter_map(|dir| Some(dir.file_name()?.to_string_lossy().into_owned()))
        .collect();
    names.sort();
    names
}

#[cfg(unix)]
fn try_lock(path: &Path, exclusive: bool) -> Result<File, TryLockError> {
    // For writing where it can be: some network file systems grant an exclusive
    // lock only then.
    // Without waiting, as a FIFO would.
    let open = |write| {
        use std::os::unix::fs::OpenOptionsExt;
        let mut options = File::options();
        options.read(true).write(write);
        options.custom_flags(libc::O_NONBLOCK).open(path)
    };
    let file = match open(exclusive) {
        Err(_) if exclusive => open(false),
        r => r,
    }
    .map_err(TryLockError::Error)?;
    let kind = file.metadata().map_err(TryLockError::Error)?.file_type();
    if !is_disk(kind) {
        let e = "it is neither a file nor a disk";
        return Err(TryLockError::Error(std::io::Error::other(e)));
    }
    if keeps_others_out(&file) {
        return lock_beside(path, exclusive);
    }
    lock(file, exclusive)
}

#[cfg(unix)]
pub(super) fn is_disk(kind: std::fs::FileType) -> bool {
    use std::os::unix::fs::FileTypeExt;
    kind.is_file() || kind.is_block_device()
}

#[cfg(windows)]
pub(super) fn is_disk(kind: std::fs::FileType) -> bool {
    kind.is_file()
}

/// Whether a lock on this file keeps every other descriptor from reading and writing it:
/// SMB has no advisory locks. Linux passes `flock` on to the server since 5.5.
#[cfg(target_os = "linux")]
fn keeps_others_out(file: &File) -> bool {
    use std::os::fd::AsRawFd;
    let mut fs = std::mem::MaybeUninit::<libc::statfs>::zeroed();
    // SAFETY: it only writes to `fs`, of which zeroed is a value.
    let fs = unsafe {
        libc::fstatfs(file.as_raw_fd(), fs.as_mut_ptr());
        fs.assume_init()
    };
    is_smb(fs.f_type as u32)
}

/// `f_type` of the kernel's `cifs`, `smb2` and `smbfs`.
#[cfg(target_os = "linux")]
fn is_smb(magic: u32) -> bool {
    matches!(magic, 0xFF53_4D42 | 0xFE53_4D42 | 0x517B)
}

/// The same for macOS, whose `smbfs` also asks the server for the lock.
#[cfg(target_os = "macos")]
fn keeps_others_out(file: &File) -> bool {
    use std::os::fd::AsRawFd;
    let mut fs = std::mem::MaybeUninit::<libc::statfs>::zeroed();
    // SAFETY: it only writes to `fs`, of which zeroed is a value.
    let fs = unsafe {
        libc::fstatfs(file.as_raw_fd(), fs.as_mut_ptr());
        fs.assume_init()
    };
    is_smb(&fs.f_fstypename)
}

#[cfg(target_os = "macos")]
fn is_smb(name: &[libc::c_char]) -> bool {
    name.iter().map(|c| *c as u8).take(6).eq(*b"smbfs\0")
}

#[cfg(windows)]
fn try_lock(path: &Path, exclusive: bool) -> Result<File, TryLockError> {
    lock_beside(path, exclusive)
}

/// A lock on a file that stands for the image.
fn lock_beside(path: &Path, exclusive: bool) -> Result<File, TryLockError> {
    let locks = nanosb_platform::sys::nanosb_home().join("locks");
    lock_in(&locks.join("disks"), path, exclusive)
}

fn lock_in(dir: &Path, path: &Path, exclusive: bool) -> Result<File, TryLockError> {
    use sha2::Digest;
    std::fs::create_dir_all(dir).map_err(TryLockError::Error)?;
    let name = path.to_string_lossy();
    let name = match cfg!(windows) {
        true => name.to_lowercase(),
        false => name.into_owned(),
    };
    let id: String = sha2::Sha256::digest(name.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let file = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dir.join(id))
        .map_err(TryLockError::Error)?;
    lock(file, exclusive)
}

fn lock(file: File, exclusive: bool) -> Result<File, TryLockError> {
    if exclusive {
        file.try_lock()?;
    } else {
        file.try_lock_shared()?;
    }
    Ok(file)
}

/// The image and the files it takes data from: the extents of a VMDK, the backing
/// file of a qcow2, and so on. What cannot be read is left to the VM to report.
fn chain(path: &Path, format: &str) -> Vec<PathBuf> {
    let mut files = vec![path.to_path_buf()];
    let mut next = 0;
    while next < files.len() && files.len() < MAX_CHAIN {
        let file = files[next].clone();
        // A file further down says itself what it is.
        for f in references(&file, if next == 0 { format } else { "" }) {
            // A guest may have written the name: nothing that an open waits for.
            if f.is_file() && !files.contains(&f) {
                files.push(f);
            }
        }
        next += 1;
    }
    files
}

/// The other files that the image itself names: what it is based on, and its parts.
pub(super) fn references(path: &Path, format: &str) -> Vec<PathBuf> {
    use std::io::{Read, Seek, SeekFrom};
    if format == "raw" {
        return Vec::new();
    }
    let head = |file: &mut File, at: u64, len: usize| {
        let mut buf = Vec::new();
        file.seek(SeekFrom::Start(at)).ok()?;
        file.take(len as u64).read_to_end(&mut buf).ok()?;
        Some(buf)
    };
    // Nothing that an open waits for.
    let disk = std::fs::metadata(path).is_ok_and(|m| is_disk(m.file_type()));
    let Some((mut file, start)) = disk
        .then(|| File::open(path).ok())
        .flatten()
        .and_then(|mut f| head(&mut f, 0, 64 * 1024).map(|h| (f, h)))
    else {
        return Vec::new();
    };
    let dir = path.parent().unwrap_or(Path::new(""));
    if start.starts_with(b"QFI\xfb") && start.len() >= 20 {
        // Offset (u64) and length (u32) of the backing file's name, big-endian.
        let at = u64::from_be_bytes(start[8..16].try_into().unwrap_or_default());
        let len = u32::from_be_bytes(start[16..20].try_into().unwrap_or_default());
        if at == 0 || len == 0 || len > 1023 {
            return Vec::new();
        }
        let name = head(&mut file, at, len as usize).unwrap_or_default();
        return vec![dir.join(String::from_utf8_lossy(&name).as_ref())];
    }
    if !start.starts_with(b"# Disk DescriptorFile") {
        return Vec::new();
    }
    // `RW 65536 FLAT "vol.raw" 0`
    String::from_utf8_lossy(&start)
        .lines()
        .filter(|l| ["RW ", "RDONLY "].iter().any(|k| l.starts_with(k)))
        .filter_map(|l| Some(dir.join(l.split('"').nth(1)?)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn image(path: &Path, format: &str, readonly: bool) -> Image {
        Image {
            path: path.to_path_buf(),
            format: format.into(),
            readonly,
            volume: None,
            required: false,
        }
    }

    /// Waits a little, as a start does: a program that another test starts has this
    /// one's locks, too, until it runs, also when they were given back here.
    fn get(images: &[Image]) -> Result<DiskLocks, String> {
        acquire_within(images, None, Duration::from_secs(1))
    }

    #[test]
    fn one_writer_or_many_readers() {
        let dir = tempfile::tempdir().unwrap();
        let raw = dir.path().join("vol.raw");
        std::fs::write(&raw, [0; 4096]).unwrap();
        let (rw, ro) = (image(&raw, "raw", false), image(&raw, "raw", true));
        let writer = get(std::slice::from_ref(&rw)).unwrap();
        assert_eq!((writer.files.len(), writer.notices.len()), (1, 0));
        // The image stays usable for the VM, which opens it by itself.
        assert_eq!(std::fs::read(&raw).unwrap().len(), 4096);
        std::fs::write(&raw, [1; 4096]).unwrap();
        for i in [&rw, &ro] {
            let e = get(std::slice::from_ref(i)).unwrap_err();
            assert!(e.contains("vol.raw is in use by another sandbox"), "{e}");
        }
        drop(writer);
        let readers = [&ro, &ro].map(|i| get(std::slice::from_ref(i)).unwrap());
        assert!(get(std::slice::from_ref(&rw)).is_err());
        drop(readers);
        get(std::slice::from_ref(&rw)).unwrap();
        // Within one sandbox: only if nobody writes.
        get(&[ro.clone(), ro.clone()]).unwrap();
        for pair in [
            [ro.clone(), rw.clone()],
            [rw.clone(), ro],
            [rw.clone(), rw.clone()],
        ] {
            assert!(get(&pair).unwrap_err().contains("twice"));
        }
    }

    /// As on a Windows share: the image itself is not locked, so the VM can use it.
    #[test]
    fn a_lock_beside_the_image_leaves_the_image_alone() {
        let dir = tempfile::tempdir().unwrap();
        let (locks, raw) = (dir.path().join("locks"), dir.path().join("vol.raw"));
        std::fs::write(&raw, "text").unwrap();
        let writer = lock_in(&locks, &raw, true).unwrap();
        for exclusive in [true, false] {
            let e = lock_in(&locks, &raw, exclusive).unwrap_err();
            assert!(matches!(e, TryLockError::WouldBlock));
        }
        lock(File::options().write(true).open(&raw).unwrap(), true).unwrap();
        lock_in(&locks, &dir.path().join("other.raw"), true).unwrap();
        drop(writer);
        // (Not at once, see `get`.)
        let until = Instant::now() + Duration::from_secs(1);
        while lock_in(&locks, &raw, false).is_err() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(10));
        }
        let _readers = [1, 2].map(|_| lock_in(&locks, &raw, false).unwrap());
        assert!(lock_in(&locks, &raw, true).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn windows_shares_are_told_from_other_disks() {
        #[cfg(target_os = "linux")]
        for (magic, smb) in [(0xFF53_4D42, true), (0xFE53_4D42, true), (0xEF53, false)] {
            assert_eq!(is_smb(magic), smb);
        }
        #[cfg(target_os = "macos")]
        for (name, smb) in [("smbfs", true), ("apfs", false), ("smbfsx", false)] {
            let mut field = [0; 16];
            for (to, from) in field.iter_mut().zip(name.bytes()) {
                *to = from as libc::c_char;
            }
            assert_eq!(is_smb(&field), smb, "{name}");
        }
        assert!(!keeps_others_out(&tempfile::tempfile().unwrap()));
    }

    #[test]
    fn a_start_waits_for_a_vm_that_is_just_ending() {
        let dir = tempfile::tempdir().unwrap();
        let raw = dir.path().join("vol.raw");
        std::fs::write(&raw, "").unwrap();
        let rw = [image(&raw, "raw", false)];
        let held = get(&rw).unwrap();
        let t = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(200));
            drop(held);
        });
        acquire(&rw, None).unwrap();
        t.join().unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn one_file_by_two_names_is_used_twice() {
        let dir = tempfile::tempdir().unwrap();
        let (a, b) = (dir.path().join("a.raw"), dir.path().join("b.raw"));
        std::fs::write(&a, "").unwrap();
        std::fs::hard_link(&a, &b).unwrap();
        let pair = |ro| [image(&a, "raw", true), image(&b, "raw", ro)];
        assert!(get(&pair(false)).unwrap_err().contains("used twice"));
        assert_eq!(get(&pair(true)).unwrap().files.len(), 1);
    }

    #[cfg(unix)]
    #[test]
    fn what_is_no_disk_holds_nothing_up() {
        let dir = tempfile::tempdir().unwrap();
        let fifo = dir.path().join("fifo");
        let path = std::ffi::CString::new(fifo.to_str().unwrap()).unwrap();
        // SAFETY: a valid C string.
        assert_eq!(unsafe { libc::mkfifo(path.as_ptr(), 0o600) }, 0);
        for (format, readonly) in [("raw", false), ("qcow2", true)] {
            let locks = get(&[image(&fifo, format, readonly)]).unwrap();
            assert!(locks.notices[0].contains("neither a file nor a disk"));
        }
    }

    #[test]
    fn files_behind_an_image_are_locked_as_well() {
        let dir = tempfile::tempdir().unwrap();
        let at = |n: &str| dir.path().join(n);
        std::fs::write(at("vol.raw"), [0; 1024]).unwrap();
        std::fs::write(
            at("vol.vmdk"),
            "# Disk DescriptorFile\nversion=1\n\nRW 2 FLAT \"vol.raw\" 0\n",
        )
        .unwrap();
        // A qcow2 header that names the VMDK as its backing file.
        let mut q = b"QFI\xfb\0\0\0\x03".to_vec();
        q.extend(104u64.to_be_bytes());
        q.extend(8u32.to_be_bytes());
        q.resize(104, 0);
        q.extend(b"vol.vmdk");
        std::fs::write(at("top.qcow2"), q).unwrap();
        let names = [at("top.qcow2"), at("vol.vmdk"), at("vol.raw")];
        assert_eq!(chain(&names[0], "qcow2"), names);
        // Raw is raw, whatever is in it: a guest writes that.
        assert_eq!(chain(&at("top.qcow2"), "raw").len(), 1);

        let writer = get(&[image(&at("vol.raw"), "raw", false)]).unwrap();
        assert!(get(&[image(&at("top.qcow2"), "qcow2", false)]).is_err());
        assert!(get(&[image(&at("vol.vmdk"), "vmdk", true)]).is_err());
        drop(writer);
        // Two that write on top of the same base are fine.
        std::fs::copy(at("top.qcow2"), at("other.qcow2")).unwrap();
        let one = get(&[image(&at("top.qcow2"), "qcow2", false)]).unwrap();
        let two = get(&[image(&at("other.qcow2"), "qcow2", false)]).unwrap();
        assert_eq!((one.files.len(), two.files.len()), (3, 3));
    }

    #[test]
    fn the_other_sandbox_is_named() {
        let dir = tempfile::tempdir().unwrap();
        let raw = dir.path().join("vol.raw");
        std::fs::write(&raw, "").unwrap();
        let raw = raw.canonicalize().unwrap();
        let boxes = dir.path().join("sandboxes");
        for (name, state, disk) in [
            ("db", "running", true),
            ("old", "stopped", true),
            ("web", "running", false),
            ("me", "starting", true),
            ("root", "running", true),
        ] {
            let d = boxes.join(name);
            std::fs::create_dir_all(&d).unwrap();
            let format = disk.then_some("raw");
            let mounts = serde_json::json!([{ "host_path": raw, "disk_image": format }]);
            let config = match name {
                "root" => serde_json::json!({ "rootfs": { "source": "disk_image", "path": raw } }),
                _ => serde_json::json!({ "mounts": mounts }),
            };
            std::fs::write(d.join("config.json"), config.to_string()).unwrap();
            let state = serde_json::json!({ "state": state });
            std::fs::write(d.join("state.json"), state.to_string()).unwrap();
        }
        let me = boxes.join("me");
        assert_eq!(users_of(&boxes, &raw, Some(&me)), ["db", "root"]);
        // A folder in it names the sandbox as well.
        std::fs::create_dir(me.join("disk")).unwrap();
        let own = me.join("disk");
        assert_eq!(users_of(&boxes, &raw, Some(&own)), ["db", "root"]);
    }

    /// No such file, or a file system without locks: the VM may still start.
    #[test]
    fn what_cannot_be_locked_is_a_notice() {
        let gone = image(Path::new("/no/such/vol.raw"), "raw", false);
        let locks = get(&[gone]).unwrap();
        if cfg!(unix) {
            assert!(locks.files.is_empty());
            assert!(locks.notices[0].contains("cannot be locked"));
        }
    }

    /// A shared volume has one writer, by the lock beside its disk, and is not
    /// used without that lock.
    #[test]
    fn a_shared_volume_needs_its_lock() {
        let dir = tempfile::tempdir().unwrap();
        let disk = dir.path().join("disk.raw");
        std::fs::write(&disk, "x").unwrap();
        let volume = |readonly| Image {
            volume: Some("home".into()),
            ..image(&disk, "raw", readonly)
        };
        let first = get(&[volume(false)]).unwrap();
        assert_eq!(first.files.len(), 2);
        let e = get(&[volume(false)]).unwrap_err();
        assert!(e.contains("'home' is in use"), "{e}");
        drop(first);
        // Its file is as long as the disk again, when an earlier guest cut it.
        std::fs::write(dir.path().join("volume.json"), r#"{"quota_bytes":4096}"#).unwrap();
        get(&[volume(false)]).unwrap();
        assert_eq!(std::fs::metadata(&disk).unwrap().len(), 4096);
        // Whoever holds it keeps it from being written to, also with a damaged note.
        let hold = dir.path().join(runtime_config::VOLUME_HOLD_FILE);
        std::fs::write(&hold, r#"{"reason":"moved\u001b[2J away"}"#).unwrap();
        let e = get(&[volume(false)]).unwrap_err();
        assert_eq!(e, "the volume 'home' is held: moved [2J away");
        get(&[volume(true)]).unwrap();
        std::fs::write(&hold, "").unwrap();
        let e = get(&[volume(false)]).unwrap_err();
        assert!(e.contains("held: the reason cannot be read"), "{e}");
        std::fs::remove_file(&hold).unwrap();
        get(&[volume(false)]).unwrap();
        // Nothing can be locked under this name.
        let lock = dir.path().join(runtime_config::VOLUME_LOCK_FILE);
        std::fs::remove_file(&lock).unwrap();
        std::fs::create_dir(&lock).unwrap();
        let e = get(&[volume(false)]).unwrap_err();
        assert!(e.contains("cannot be locked"), "{e}");
    }

    /// The same for a disk by its path that is required, also when it is only read.
    #[test]
    fn a_required_disk_needs_its_lock() {
        let dir = tempfile::tempdir().unwrap();
        let at = |n: &str| dir.path().join(n);
        for d in ["a", "b"] {
            std::fs::create_dir(at(d)).unwrap();
            std::fs::write(at(d).join("disk.raw"), "x").unwrap();
        }
        std::fs::write(at("a/other.raw"), "x").unwrap();
        let disk = |p: &str, readonly| Image {
            required: true,
            ..image(&at(p), "raw", readonly)
        };
        let first = get(&[disk("a/disk.raw", false), disk("b/disk.raw", false)]).unwrap();
        assert_eq!((first.files.len(), first.notices.len()), (4, 0));
        for readonly in [false, true] {
            let e = get(&[disk("a/disk.raw", readonly)]).unwrap_err();
            assert!(e.contains("in use by another sandbox"), "{e}");
        }
        drop(first);
        // One lock file cannot stand for two disks.
        let e = get(&[disk("a/disk.raw", false), disk("a/other.raw", false)]).unwrap_err();
        assert!(e.contains("a folder of its own"), "{e}");
        let _readers = [1, 2].map(|_| get(&[disk("a/disk.raw", true)]).unwrap());
        // Where nothing can be locked, it does not start. (Windows locks another file
        // in the place of an image.)
        #[cfg(unix)]
        {
            std::fs::create_dir(at("c")).unwrap();
            std::fs::create_dir(at("c/disk.raw")).unwrap();
            let e = get(&[disk("c/disk.raw", true)]).unwrap_err();
            assert!(e.contains("cannot be locked, so it is not used"), "{e}");
        }
        std::fs::create_dir(at("b").join(runtime_config::VOLUME_LOCK_FILE)).unwrap_err();
        std::fs::remove_file(at("b").join(runtime_config::VOLUME_LOCK_FILE)).unwrap();
        std::fs::create_dir(at("b").join(runtime_config::VOLUME_LOCK_FILE)).unwrap();
        let e = get(&[disk("b/disk.raw", false)]).unwrap_err();
        assert!(e.contains("cannot be locked, so it is not used"), "{e}");
    }

    /// The disk of a shared volume is not a disk image to attach by its path,
    /// whatever leads there.
    #[test]
    fn the_disk_of_a_shared_volume_is_attached_by_name_only() {
        let dir = tempfile::tempdir().unwrap();
        let volume = dir.path().join("home");
        std::fs::create_dir(&volume).unwrap();
        let disk = volume.join("disk.raw");
        std::fs::write(&disk, "x").unwrap();
        get(&[image(&disk, "raw", false)]).unwrap();
        std::fs::write(volume.join("volume.json"), r#"{"managed":true}"#).unwrap();
        #[cfg(unix)]
        let link = dir.path().join("link");
        #[cfg(unix)]
        std::os::unix::fs::symlink(&disk, &link).unwrap();
        let ways = [
            disk.clone(),
            #[cfg(unix)]
            link,
        ];
        for path in ways {
            for readonly in [false, true] {
                for required in [false, true] {
                    let image = Image {
                        required,
                        ..image(&path, "raw", readonly)
                    };
                    let e = get(&[image]).unwrap_err();
                    assert!(e.contains("shared volume 'home'"), "{e}");
                }
            }
        }
    }

    /// A start waits for a save that is still going on, however long.
    #[test]
    fn a_start_waits_for_a_running_save() {
        let dir = tempfile::tempdir().unwrap();
        let disk = dir.path().join("disk.raw");
        std::fs::write(&disk, "x").unwrap();
        let lock = |name| {
            let path = dir.path().join(name);
            nanosb_platform::sys::try_lock_exclusive(&path)
                .unwrap()
                .unwrap()
        };
        let (writer, change) = (
            lock(runtime_config::VOLUME_LOCK_FILE),
            lock(runtime_config::VOLUME_CHANGE_LOCK_FILE),
        );
        let save = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(400));
            drop(writer);
            drop(change);
        });
        let image = Image {
            volume: Some("home".into()),
            ..image(&disk, "raw", false)
        };
        acquire_within(&[image], None, Duration::from_millis(50)).unwrap();
        save.join().unwrap();
    }
}
