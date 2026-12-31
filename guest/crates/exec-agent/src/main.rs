//! Minimal in-guest exec agent for nanosandbox.
//!
//! Listens on a vsock port bridged to a host unix socket by libkrun
//! (`krun_add_vsock_port2(listen=true)`). This is the dedicated host<->guest
//! channel: it does not use the network stack, so exec works even with
//! networking disabled.
//!
//! Protocol: see `docs/protocol/exec-channel.md`. Every connection starts in
//! v1 (u32 LE length prefix + JSON); a host that sends the v2 `hello` switches
//! the connection to binary v2 framing (`nanosb_protocol::exec_v2`), which also
//! carries persistent sessions.
//!
//! Each admitted host connection is served on its own thread (up to
//! `conn_limit::MAX_CONNECTIONS`), so a long-running interactive session never
//! blocks uploads, fs calls or a second terminal.

mod boot;
mod clock;
mod conn_limit;
mod docker;
mod flush;
#[cfg(target_os = "linux")]
mod folder;
mod fs;
#[cfg(target_os = "linux")]
mod grow;
#[cfg(target_os = "linux")]
mod home;
mod identity;
#[cfg(target_os = "linux")]
mod owner;
mod peer;
mod process;
mod proto;
mod quiet;
mod relay;
mod serve;
mod session;
#[cfg(target_os = "linux")]
mod volume;
#[cfg(target_os = "linux")]
mod volume_job;
mod vsock;
mod wire;
mod workspace;

#[cfg(all(test, target_os = "linux"))]
mod mount_tests;
#[cfg(test)]
mod tests;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    // `exec-agent boot ...`: set up a disk-image root, or the volumes of a folder
    // root, then serve and/or run the workload (see boot.rs, folder.rs).
    #[cfg(target_os = "linux")]
    if args.get(1).map(String::as_str) == Some("boot") {
        boot::main(&args[2..]);
    }
    // `exec-agent relay LISTEN TARGET`: guest-side TCP relay (relay.rs).
    #[cfg(target_os = "linux")]
    if args.get(1).map(String::as_str) == Some("relay") {
        relay::main(&args[2..]);
    }
    // `exec-agent give PATH UID GID` (`-`: the workload user's): a live mount.
    #[cfg(target_os = "linux")]
    if args.get(1).map(String::as_str) == Some("give") {
        if let Err(e) = give(&args[2..]) {
            // Named by the constant the host looks for in the agent's file.
            diag(&format!("{}: {e}", runtime_config::AGENT_KNOWS_GIVE));
            std::process::exit(1);
        }
        return;
    }
    // `exec-agent volume JOB ...`: the volume helper's program (volume_job.rs).
    #[cfg(target_os = "linux")]
    if args.get(1).map(String::as_str) == Some("volume") {
        volume_job::main(&args[2..]);
    }
    // `idle`: the placeholder workload when the agent itself runs resident
    // (as root, e.g. for Docker) and the spec has no command. It keeps the
    // VM's PID-1 workload alive and does nothing else.
    if args.get(1).map(String::as_str) == Some("idle") {
        loop {
            unsafe { libc::pause() };
        }
    }
    // Anything else is a verb of a newer host. Refused: taken for a start, it
    // would apply the mounts of this sandbox a second time.
    let Some(port) = port_arg(args.get(1).map(String::as_str)) else {
        diag(&format!("exec-agent: unknown command {:?}", args[1]));
        std::process::exit(2);
    };

    if let Err(e) = run(port) {
        diag(&format!("exec-agent: {}", e));
        std::process::exit(1);
    }
}

/// The vsock port to serve: 1024 unless one is given; `None` if that is no port.
fn port_arg(arg: Option<&str>) -> Option<u32> {
    arg.map_or(Some(1024), |a| a.parse().ok())
}

/// Make the guest kernel refuse a user a hard link to a file that is not theirs
/// to write, as most distributions do. Not every kernel has the setting.
#[cfg(target_os = "linux")]
fn protect_hardlinks() {
    if let Err(e) = std::fs::write("/proc/sys/fs/protected_hardlinks", "1") {
        if e.kind() != std::io::ErrorKind::NotFound {
            diag(&format!("exec-agent: protected_hardlinks: {e}"));
        }
    }
}

/// Give a folder or file mounted into the running sandbox to the spec's owner,
/// else to the workload user, by the rules of a Windows share at boot: a
/// folder's root whoever has it, below it (and a single file) only what is
/// root's. The folder it is mounted from (`/.nanosb/hot`) stays root's.
#[cfg(target_os = "linux")]
fn give(args: &[String]) -> Result<(), String> {
    use exec_agent::tree::{give_below, give_file, open_at, open_dir, set_owner, stat};
    use exec_agent::workload_user::{recorded_user, WORKLOAD_USER_FILE};
    let [path, uid, gid] = args else {
        return Err("needs PATH UID GID".into());
    };
    let id = |s: &str| match s {
        "-" => Ok(None),
        s => s.parse::<u32>().map(Some).map_err(|e| format!("{s}: {e}")),
    };
    let (uid, gid) = (id(uid)?, id(gid)?);
    let user = recorded_user(std::fs::read_to_string(WORKLOAD_USER_FILE), false)?;
    let path = std::path::Path::new(path);
    let failed = |e: std::io::Error| format!("{}: {e}", path.display());
    let (Some(parent), Some(name)) = (path.parent(), path.file_name()) else {
        return Err("needs a path in a folder".into());
    };
    let entry = open_at(&open_dir(parent).map_err(failed)?, name, 0).map_err(failed)?;
    let kind = stat(&entry).map_err(failed)?.st_mode & libc::S_IFMT;
    let owner = (uid.or(user.map(|u| u.0)), gid.or(user.map(|u| u.1)));
    match kind {
        libc::S_IFDIR => {
            set_owner(&entry, owner.0, owner.1).map_err(failed)?;
            if let (Some(uid), Some(gid)) = owner {
                give_below(&entry, uid, gid).map_err(failed)?;
            }
        }
        libc::S_IFREG => {
            set_owner(&entry, uid, gid).map_err(failed)?;
            if let (Some(uid), Some(gid)) = owner {
                give_file(&entry, uid, gid).map_err(failed)?;
            }
        }
        _ => {}
    }
    Ok(())
}

/// What the user should know about this boot: a mount that failed, an entry
/// that was moved. On the console at once; the host reads them all from
/// [`runtime_config::BOOT_NOTICES_PATH`] once the agent answers.
#[cfg(target_os = "linux")]
fn notice(what: &str) {
    diag(&format!("exec-agent: {what}"));
    let mut all = NOTICES.lock().unwrap_or_else(|p| p.into_inner());
    all.push(what.to_string());
}

#[cfg(target_os = "linux")]
static NOTICES: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

/// Write what [`notice`] collected, for the host.
#[cfg(target_os = "linux")]
fn write_notices() {
    let all = NOTICES.lock().unwrap_or_else(|p| p.into_inner());
    if all.is_empty() {
        return;
    }
    let json = serde_json::to_string(&*all).unwrap_or_default();
    if let Err(e) = std::fs::write(runtime_config::BOOT_NOTICES_PATH, json) {
        diag(&format!(
            "exec-agent: {}: {e}",
            runtime_config::BOOT_NOTICES_PATH
        ));
    }
}

/// Write a diagnostic line straight to fd 2 (unbuffered, bypasses stdio).
fn diag(msg: &str) {
    let mut line = String::from(msg);
    line.push('\n');
    let bytes = line.as_bytes();
    unsafe {
        libc::write(2, bytes.as_ptr() as *const libc::c_void, bytes.len());
    }
}

/// `setrlimit`'s resource type: `__rlimit_resource_t` (u32) on glibc,
/// `c_int` on musl (the shipped guest build) and elsewhere.
#[cfg(all(target_os = "linux", target_env = "gnu"))]
pub(crate) type RlimitResource = libc::__rlimit_resource_t;
#[cfg(not(all(target_os = "linux", target_env = "gnu")))]
pub(crate) type RlimitResource = libc::c_int;

fn rlimit_resource(name: &str) -> Option<RlimitResource> {
    let name = name
        .strip_prefix("RLIMIT_")
        .unwrap_or(name)
        .to_ascii_uppercase();
    Some(match name.as_str() {
        "NOFILE" | "OFILE" => libc::RLIMIT_NOFILE,
        "NPROC" => libc::RLIMIT_NPROC,
        "FSIZE" => libc::RLIMIT_FSIZE,
        "AS" => libc::RLIMIT_AS,
        "CPU" => libc::RLIMIT_CPU,
        "CORE" => libc::RLIMIT_CORE,
        "DATA" => libc::RLIMIT_DATA,
        "STACK" => libc::RLIMIT_STACK,
        "MEMLOCK" => libc::RLIMIT_MEMLOCK,
        _ => return None,
    })
}

fn parse_limit(value: &str) -> libc::rlim_t {
    let v = value.trim();
    if v.is_empty()
        || v == "-"
        || v.eq_ignore_ascii_case("infinity")
        || v.eq_ignore_ascii_case("unlimited")
    {
        libc::RLIM_INFINITY
    } else {
        v.parse::<libc::rlim_t>().unwrap_or(libc::RLIM_INFINITY)
    }
}

pub(crate) fn parse_rlimits(specs: &[String]) -> Vec<(RlimitResource, libc::rlimit)> {
    let mut out = Vec::new();
    for spec in specs {
        let Some((resource, values)) = spec.split_once('=') else {
            continue;
        };
        let Some(code) = rlimit_resource(resource) else {
            diag(&format!("exec-agent: unknown rlimit '{}'", resource));
            continue;
        };
        let (soft, hard) = match values.split_once(':') {
            Some((s, h)) => (s, h),
            None => (values, values),
        };
        out.push((
            code,
            libc::rlimit {
                rlim_cur: parse_limit(soft),
                rlim_max: parse_limit(hard),
            },
        ));
    }
    out
}

#[derive(serde::Deserialize)]
struct MountPlan {
    target: String,
    kind: String,
    #[serde(default)]
    tag: Option<String>,
    #[serde(default)]
    source: Option<String>,
    #[serde(default)]
    fstype: Option<String>,
    #[serde(default)]
    options: Vec<String>,
    #[serde(default)]
    uid: Option<u32>,
    #[serde(default)]
    gid: Option<u32>,
    #[serde(default)]
    readonly: bool,
    /// Give what root owns in this share to the workload user (the host's
    /// choice: its own `state/` folders; on Windows every share).
    #[serde(default)]
    give: bool,
    /// Whatever owner the share's root has now, make it the spec's `uid` /
    /// `gid`, else the workload user. Only the Windows driver sends this: its
    /// virtio-fs server reports files without a stored owner as the root's.
    #[serde(default)]
    give_root: bool,
    /// A shared volume, or another disk the sandbox cannot do without: it must be
    /// mounted for the sandbox to start.
    #[serde(default)]
    volume: bool,
    /// Folders of this volume, from its root, that stay in sight where a later
    /// mount covers them ([`Taken`]).
    #[serde(default)]
    on_top: Vec<String>,
    /// Folders that this volume does not have: those of the sandbox's own root are
    /// mounted over them ([`Taken`]).
    #[serde(default)]
    keep_out: Vec<String>,
}

/// What applying the startup config leaves to do.
#[cfg(target_os = "linux")]
struct Started {
    docker: Option<runtime_config::DockerConfig>,
    /// The mounted shares to give to the workload user.
    give: Vec<Given>,
}

#[cfg(target_os = "linux")]
struct Given {
    /// What was really mounted: its path may lead to something else, or to
    /// nothing.
    mounted: std::os::fd::OwnedFd,
    /// The owner the spec asks for, instead of the user.
    uid: Option<u32>,
    gid: Option<u32>,
}

/// The guest device of a `disk` mount: its `source` when that is a guest
/// device path, else the virtio-blk disk whose serial is its `tag` (the
/// host's block id; device letters follow the attach order).
fn disk_source(plan: &MountPlan) -> Result<String, String> {
    match (plan.source.as_deref(), plan.tag.as_deref()) {
        (Some(src), _) if src.starts_with("/dev/") => Ok(src.to_string()),
        (_, Some(tag)) => {
            boot::resolve_device(&format!("serial:{tag}"), std::path::Path::new("/sys/block"))
        }
        (Some(src), None) => Ok(src.to_string()),
        (None, None) => Err(format!("disk mount {} has no source", plan.target)),
    }
}

/// Mount one entry of the plan. Its target is walked as `home::make` does, so
/// no link the workload user left there moves the mount somewhere else, and
/// the mount itself goes onto the entry that walk found. The folders of a volume that
/// go on top of all mounts are added to `on_top`.
#[cfg(target_os = "linux")]
fn apply_one_mount(
    plan: &MountPlan,
    tree: &exec_agent::tree::Tree,
    on_top: &mut Vec<Taken>,
) -> Result<std::os::fd::OwnedFd, String> {
    use exec_agent::tree::{open_at, proc_path, InTheWay, Want};
    use std::os::unix::ffi::OsStrExt;
    let path_c = |p: std::path::PathBuf| {
        std::ffi::CString::new(p.as_os_str().as_bytes()).map_err(|e| e.to_string())
    };
    // A file is bind-mounted over a file: an empty one is created to cover.
    let want = if plan.kind == "file" {
        Want::File
    } else {
        Want::Dir
    };
    // The file itself, wherever its name leads by now; held until the mount,
    // and opened first: without it nothing is prepared.
    let source_file = match &plan.source {
        Some(p) if plan.kind == "file" => {
            Some(open_bind_source(std::path::Path::new(p)).map_err(|e| format!("{p}: {e}"))?)
        }
        _ => None,
    };
    let found = home::make(
        tree,
        std::path::Path::new(&plan.target),
        want,
        InTheWay::MoveAside,
    )
    .map_err(|e| e.to_string())?;
    let (dir, name) = found.at.as_ref().ok_or("the target is the root")?;
    let target = path_c(found.proc_path())?;
    let mut flags: libc::c_ulong = 0;
    for opt in &plan.options {
        match opt.as_str() {
            "noexec" => flags |= libc::MS_NOEXEC as libc::c_ulong,
            "nosuid" => flags |= libc::MS_NOSUID as libc::c_ulong,
            "nodev" => flags |= libc::MS_NODEV as libc::c_ulong,
            "ro" => flags |= libc::MS_RDONLY as libc::c_ulong,
            _ => {}
        }
    }
    if plan.readonly {
        flags |= libc::MS_RDONLY as libc::c_ulong;
    }
    let (source, fstype, extra) = match plan.kind.as_str() {
        "tmpfs" => ("tmpfs".to_string(), "tmpfs".to_string(), 0u64),
        "virtiofs" => (
            plan.tag.clone().unwrap_or_default(),
            "virtiofs".to_string(),
            0u64,
        ),
        "file" => (
            plan.source.clone().unwrap_or_default(),
            String::new(),
            libc::MS_BIND,
        ),
        "disk" => (
            disk_source(plan)?,
            plan.fstype.clone().unwrap_or_else(|| "auto".to_string()),
            0u64,
        ),
        other => return Err(format!("unknown mount kind '{other}'")),
    };
    // tmpfs consumes size/mode in the data string; virtiofs rejects bind
    // options such as rbind/rprivate and is already mounted at the share root.
    let data = match plan.kind.as_str() {
        "tmpfs" => plan.options.join(","),
        "disk" if plan.options.iter().any(|o| o == "discard") => "discard".into(),
        _ => String::new(),
    };
    let source = match &source_file {
        Some(fd) => proc_path(fd).to_string_lossy().into_owned(),
        None => source,
    };
    let c_source = std::ffi::CString::new(source).map_err(|e| e.to_string())?;
    let c_fstype = std::ffi::CString::new(fstype).map_err(|e| e.to_string())?;
    let mount = |data: &str| -> Result<(), std::io::Error> {
        let c_data = std::ffi::CString::new(data)?;
        let rc = unsafe {
            libc::mount(
                c_source.as_ptr(),
                target.as_ptr(),
                c_fstype.as_ptr(),
                flags | extra,
                c_data.as_ptr() as *const libc::c_void,
            )
        };
        match rc {
            0 => Ok(()),
            _ => Err(std::io::Error::last_os_error()),
        }
    };
    match mount(&data) {
        // ext4's answer to a journal that needs recovery on a device that cannot
        // be written: the last sandbox with this disk was stopped by force. The
        // host lets no other one write to it meanwhile. What the journal holds is
        // missing, so parts of the file system may not fit together.
        Err(e) if skips_journal(plan, &e) => {
            mount("noload").map_err(|e| e.to_string())?;
            notice(&format!(
                "{} was not closed cleanly, and it is mounted read-only without a repair: \
                 files or folders can be damaged, and the last writes missing. To repair it, \
                 stop every sandbox that uses it, then mount it writable in one",
                plan.target
            ));
        }
        Err(e) if plan.volume && plan.readonly && e.raw_os_error() == Some(libc::EROFS) => {
            return Err(
                "it was not closed cleanly, and it cannot be repaired read-only: mount it \
                 writable in one sandbox first"
                    .into(),
            )
        }
        r => r.map_err(|e| e.to_string())?,
    }
    // Opened again by name, the entry is what was mounted.
    let mut mounted = open_at(dir, name, 0).map_err(|e| format!("open the mount: {e}"))?;
    if plan.volume {
        if let Some(seen) = prepare_volume(plan, tree, &found, &mounted)? {
            replace_mount(&mounted, &seen, &found.fd)?;
            mounted = open_at(dir, name, 0).map_err(|e| format!("open the mount: {e}"))?;
        }
        on_top.extend(part_volume(plan, tree, &found.fd, &mounted)?);
    }
    let target = path_c(proc_path(&mounted))?;
    // The kernel ignores MS_RDONLY on a new bind mount; it takes a remount.
    if extra & libc::MS_BIND != 0 && flags & (libc::MS_RDONLY as libc::c_ulong) != 0 {
        let rc = unsafe {
            libc::mount(
                std::ptr::null(),
                target.as_ptr(),
                std::ptr::null(),
                flags | libc::MS_BIND as libc::c_ulong | libc::MS_REMOUNT as libc::c_ulong,
                std::ptr::null(),
            )
        };
        if rc != 0 {
            return Err(format!(
                "remount read-only: {}",
                std::io::Error::last_os_error()
            ));
        }
    }
    if gives_root(plan, dir) {
        // Here, before anything looks a file up: what has no stored owner
        // follows the root, and the kernel keeps the first answer for a while.
        let user = tree.user.as_ref();
        let uid = plan.uid.or(user.map(|u| u.uid));
        let gid = plan.gid.or(user.map(|u| u.gid));
        if let Err(e) = exec_agent::tree::set_owner(&mounted, uid, gid) {
            notice(&format!("the owner of {} is not changed: {e}", plan.target));
        }
    } else if plan.readonly && (plan.uid.is_some() || plan.gid.is_some()) {
        let st = exec_agent::tree::stat(&mounted).map_err(|e| e.to_string())?;
        if plan.uid.is_some_and(|u| u != st.st_uid) || plan.gid.is_some_and(|g| g != st.st_gid) {
            notice(&format!(
                "the uid and gid set for {} have no effect: it is mounted read-only",
                plan.target
            ));
        }
    } else if plan.uid.is_some() || plan.gid.is_some() {
        let uid = plan.uid.map(|u| u as libc::uid_t).unwrap_or(u32::MAX);
        let gid = plan.gid.map(|g| g as libc::gid_t).unwrap_or(u32::MAX);
        unsafe {
            libc::chown(target.as_ptr(), uid, gid);
        }
    }
    Ok(mounted)
}

/// Get the shared volume `mounted` over `below` ready for the workload user. What it
/// returns is to be mounted instead: a volume whose owner has another number
/// ([`owner::seen_as`]).
#[cfg(target_os = "linux")]
fn prepare_volume(
    plan: &MountPlan,
    tree: &exec_agent::tree::Tree,
    below: &exec_agent::tree::Found,
    mounted: &std::os::fd::OwnedFd,
) -> Result<Option<std::os::fd::OwnedFd>, String> {
    tree.add_volume(mounted).map_err(|e| e.to_string())?;
    let user = tree.user.as_ref();
    // A volume with parts is a home, whatever the image says about its user.
    let is_home =
        parted(plan) || user.is_some_and(|u| u.home.as_deref() == Some(below.path.as_path()));
    if !plan.readonly {
        // Only the runtime made this folder, so its owner says nothing.
        let ours = below.created || tree.is_ours(&below.path);
        let owner = user.filter(|_| ours || is_home).map(|u| (u.uid, u.gid));
        volume::fill(mounted, &below.fd, owner, &plan.keep_out)
            .map_err(|e| format!("copy its first contents: {e}"))?;
    }
    let Some(user) = user else { return Ok(None) };
    let image = tree.passwd().unwrap_or_default();
    // One that is only read was never refused.
    owner::seen_as(
        mounted,
        (user.uid, user.gid),
        is_home && !plan.readonly,
        &image,
    )
}

/// Whether some folders of the volume `plan` are apart from it.
#[cfg(target_os = "linux")]
fn parted(plan: &MountPlan) -> bool {
    !plan.on_top.is_empty() || !plan.keep_out.is_empty()
}

/// Take away what is `mounted` over the folder `below`, and mount `new` there.
#[cfg(target_os = "linux")]
fn replace_mount(
    mounted: &std::os::fd::OwnedFd,
    new: &std::os::fd::OwnedFd,
    below: &std::os::fd::OwnedFd,
) -> Result<(), String> {
    use std::os::unix::ffi::OsStrExt;
    let old = exec_agent::tree::proc_path(mounted);
    let old = std::ffi::CString::new(old.as_os_str().as_bytes()).map_err(|e| e.to_string())?;
    // Detached, because `mounted` itself keeps it busy.
    // SAFETY: the path ends with NUL.
    if unsafe { libc::umount2(old.as_ptr(), libc::MNT_DETACH) } != 0 {
        return Err(std::io::Error::last_os_error().to_string());
    }
    move_mount(new, below).map_err(|e| e.to_string())
}

/// Mount `new`, which is at no place yet, over the folder `over`.
#[cfg(target_os = "linux")]
fn move_mount(new: &std::os::fd::OwnedFd, over: &std::os::fd::OwnedFd) -> std::io::Result<()> {
    use std::os::fd::AsRawFd;
    // SAFETY: the paths are empty strings that end with NUL.
    let rc = unsafe {
        libc::syscall(
            libc::SYS_move_mount,
            new.as_raw_fd(),
            c"".as_ptr(),
            over.as_raw_fd(),
            c"".as_ptr(),
            libc::MOVE_MOUNT_F_EMPTY_PATH | libc::MOVE_MOUNT_T_EMPTY_PATH,
        )
    };
    match rc {
        0 => Ok(()),
        _ => Err(std::io::Error::last_os_error()),
    }
}

/// A mount of the folder `folder` in `dir`, made where it is missing, that is not at any
/// place yet ([`Taken`]). No link is followed.
#[cfg(target_os = "linux")]
fn take_folder(
    dir: &std::os::fd::OwnedFd,
    folder: &str,
    owner: (u32, u32),
) -> Result<std::os::fd::OwnedFd, String> {
    use std::os::fd::{AsRawFd, FromRawFd};
    let dir = exec_agent::tree::make_dir_in(dir, std::path::Path::new(folder), owner)
        .map_err(|e| e.to_string())?;
    let flags = libc::OPEN_TREE_CLONE | libc::OPEN_TREE_CLOEXEC | libc::AT_EMPTY_PATH as u32;
    // SAFETY: the path is an empty string that ends with NUL.
    let fd = unsafe { libc::syscall(libc::SYS_open_tree, dir.as_raw_fd(), c"".as_ptr(), flags) };
    match i32::try_from(fd) {
        // SAFETY: a new descriptor that nobody else has.
        Ok(fd) if fd >= 0 => Ok(unsafe { std::os::fd::OwnedFd::from_raw_fd(fd) }),
        _ => Err(std::io::Error::last_os_error().to_string()),
    }
}

/// A folder of a volume or of the sandbox's root, to be mounted in the volume. Taken
/// before anything is mounted there: later the way to it leads into what covers it.
#[cfg(target_os = "linux")]
struct Taken {
    place: std::path::PathBuf,
    folder: std::os::fd::OwnedFd,
}

#[cfg(target_os = "linux")]
impl Taken {
    /// Mount it over what is at its place by now.
    fn put(&self, tree: &exec_agent::tree::Tree) -> Result<(), String> {
        use exec_agent::tree::{InTheWay, Want};
        let failed = |e: std::io::Error| {
            format!(
                "{} in the volume cannot be mounted: {e}",
                self.place.display()
            )
        };
        let over = home::make(tree, &self.place, Want::Dir, InTheWay::Refuse).map_err(failed)?;
        move_mount(&self.folder, &over.fd).map_err(failed)
    }
}

/// Take the folders of the volume `mounted` that stay on top, and mount those of `below`,
/// the folder of the sandbox's root that the volume is mounted over, at the places of
/// the ones it does not have.
#[cfg(target_os = "linux")]
fn part_volume(
    plan: &MountPlan,
    tree: &exec_agent::tree::Tree,
    below: &std::os::fd::OwnedFd,
    mounted: &std::os::fd::OwnedFd,
) -> Result<Vec<Taken>, String> {
    let owner = match &tree.user {
        Some(u) => (u.uid, u.gid),
        None => exec_agent::tree::stat(mounted)
            .map(|st| (st.st_uid, st.st_gid))
            .map_err(|e| e.to_string())?,
    };
    let take = |dir, folder: &String| {
        take_folder(dir, folder, owner).map(|taken| Taken {
            place: std::path::Path::new(&plan.target).join(folder),
            folder: taken,
        })
    };
    let in_volume = |f: &String| take(mounted, f).map_err(|e| format!("its folder {f}: {e}"));
    let on_top = plan
        .on_top
        .iter()
        .map(in_volume)
        .collect::<Result<_, _>>()?;
    // Their places first, and all of them, so that a link in the volume is found.
    for folder in &plan.keep_out {
        in_volume(folder)?;
    }
    for folder in &plan.keep_out {
        let own = take(below, folder);
        own.map_err(|e| format!("the sandbox's own folder {folder}: {e}"))?
            .put(tree)?;
    }
    Ok(on_top)
}

/// Whether the share `plan` keeps files out of a volume among `plans`: of an agent's folder
/// on the host, the volume has only some folders. Without the share the agent would write
/// its sign-in into the volume.
#[cfg(target_os = "linux")]
fn keeps_out(plan: &MountPlan, plans: &[MountPlan]) -> bool {
    let place = std::path::Path::new(&plan.target);
    let in_volume = |v: &&MountPlan| parted(v) && place.starts_with(&v.target);
    plan.kind == "virtiofs" && plans.iter().any(|v| in_volume(&v))
}

/// Whether a mount that failed with `e` is tried again without the journal: only
/// a read-only ext4 disk, and only for the error of a recovery it cannot do. Not a
/// volume: what it holds must be whole.
#[cfg(target_os = "linux")]
fn skips_journal(plan: &MountPlan, e: &std::io::Error) -> bool {
    plan.kind == "disk"
        && plan.readonly
        && !plan.volume
        && plan.fstype.as_deref() == Some("ext4")
        && e.raw_os_error() == Some(libc::EROFS)
}

/// Where the folders that single files are shared from are mounted.
#[cfg(target_os = "linux")]
const STAGING_DIR: &str = "/.nanosb/mnt";

/// Close [`STAGING_DIR`] to everyone but root before anything is mounted in it.
/// The files are bound to their targets, so nobody needs the path, and who
/// owns a folder there could add, replace and remove files in it by path. A
/// link in its place is refused: it would close some other folder.
#[cfg(target_os = "linux")]
fn close_staging(tree: &exec_agent::tree::Tree) -> std::io::Result<()> {
    use exec_agent::tree::{InTheWay, Want};
    use std::os::unix::fs::PermissionsExt;
    let dir = std::path::Path::new(STAGING_DIR);
    let found = home::make(tree, dir, Want::Dir, InTheWay::Refuse)?;
    if found.path != dir {
        return Err(std::io::Error::other("a link is in its place"));
    }
    std::fs::set_permissions(found.proc_path(), std::fs::Permissions::from_mode(0o700))
}

/// Whether the root of a mounted share gets an owner whatever it has now.
/// `parent` is the folder it is mounted in. Of the runtime's own folders only
/// those of single files, and only if no user can get there.
#[cfg(target_os = "linux")]
fn gives_root(plan: &MountPlan, parent: &std::os::fd::OwnedFd) -> bool {
    let closed = || {
        plan.target.starts_with(&format!("{STAGING_DIR}/"))
            && exec_agent::tree::stat(parent)
                .is_ok_and(|st| st.st_uid == 0 && st.st_mode & 0o077 == 0)
    };
    plan.give_root && !plan.readonly && (!plan.target.starts_with("/.nanosb/") || closed())
}

/// Whether a mounted share is given to the workload user. Not a read-only one,
/// nor the ones below `/.nanosb` (the folders single files are shared from, the
/// live mounts): those expose more than what was mounted.
#[cfg(target_os = "linux")]
fn to_give(plan: &MountPlan) -> bool {
    plan.give
        && !plan.readonly
        && matches!(plan.kind.as_str(), "virtiofs" | "file")
        && !plan.target.starts_with("/.nanosb/")
}

/// The file to bind for a single-file mount, out of its folder's share. The
/// share is writable in the guest, so a link there must not lead out of it.
#[cfg(target_os = "linux")]
fn open_bind_source(path: &std::path::Path) -> std::io::Result<std::os::fd::OwnedFd> {
    use exec_agent::tree::{open_dir, stat};
    use std::os::unix::fs::OpenOptionsExt;
    let share = stat(&open_dir(path.parent().unwrap_or(path))?)?.st_dev;
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_PATH)
        .open(path)?;
    let fd = std::os::fd::OwnedFd::from(file);
    if stat(&fd)?.st_dev != share {
        return Err(std::io::Error::other("the file is a link out of its share"));
    }
    Ok(fd)
}

/// Apply the startup config (rlimits, hostname, mounts) and return the
/// Docker config to bootstrap, if Docker is enabled. The caller starts the
/// bootstrap ([`start_docker`]) in the process that keeps serving the exec
/// channel: `exec-agent boot` forks before it, so a thread spawned here
/// would not survive in the serving child. `tree` is the root, see
/// `home::make`.
#[cfg(target_os = "linux")]
fn apply_startup_config(tree: &exec_agent::tree::Tree) -> Result<Started, String> {
    protect_hardlinks();
    if let Ok(specs) = std::env::var("NANOSB_RLIMITS") {
        let limits: Vec<String> = serde_json::from_str(&specs).unwrap_or_default();
        for (resource, limit) in parse_rlimits(&limits) {
            unsafe {
                if libc::setrlimit(resource, &limit) != 0 {
                    diag("exec-agent: startup setrlimit failed");
                }
            }
        }
    }
    if let Ok(hostname) = std::env::var("NANOSB_HOSTNAME") {
        if !hostname.is_empty() {
            if let Ok(c) = std::ffi::CString::new(hostname.clone()) {
                unsafe {
                    if libc::sethostname(c.as_ptr(), hostname.len()) != 0 {
                        diag("exec-agent: sethostname failed");
                    }
                }
            }
        }
    }
    // Registry credentials ride the boot env (secrets channel), never
    // NANOSB_DOCKER. Drop the var from our env while still single-threaded so
    // exec sessions do not inherit it; docker.rs writes them to the /run tmpfs.
    let registry_auths = std::env::var(runtime_config::DOCKER_AUTH_ENV)
        .ok()
        .and_then(|raw| {
            exec_agent::docker_plan::registry_auths_from_env(&raw)
                .map_err(|e| diag(&format!("exec-agent: {}", e)))
                .ok()
        })
        .unwrap_or_default();
    std::env::remove_var(runtime_config::DOCKER_AUTH_ENV);
    let docker = match std::env::var("NANOSB_DOCKER") {
        Ok(docker) => match serde_json::from_str::<runtime_config::DockerConfig>(&docker) {
            Ok(mut cfg) => {
                cfg.registry_auths = registry_auths;
                Some(cfg)
            }
            Err(e) => {
                diag(&format!("exec-agent: bad NANOSB_DOCKER: {}", e));
                None
            }
        },
        Err(_) => None,
    };
    let docker_enabled = docker.as_ref().is_some_and(|d| d.enabled);
    // What root writes to `/etc` goes there before anything is mounted: a file
    // the user mounts over it is the user's, on the host.
    if let Some(cfg) = docker.as_ref().filter(|d| d.enabled) {
        docker::write_daemon_json(cfg);
    }
    let mut give = Vec::new();
    if let Ok(mounts) = std::env::var("NANOSB_MOUNTS") {
        match serde_json::from_str::<Vec<MountPlan>>(&mounts) {
            Ok(plans) => {
                let staging = format!("{STAGING_DIR}/");
                // An agent that is not root cannot, and mounts nothing either.
                let root = unsafe { libc::geteuid() } == 0;
                if root && plans.iter().any(|p| p.target.starts_with(&staging)) {
                    if let Err(e) = close_staging(tree) {
                        notice(&format!("{STAGING_DIR} is not closed to the user: {e}"));
                    }
                }
                let mut on_top = Vec::new();
                for plan in &plans {
                    // The Docker bootstrap owns the data disk: it formats a
                    // blank one, mounts it and grows the file system after
                    // the host grew the image.
                    // (Not a volume, which must be there before the workload.)
                    if docker_enabled
                        && !plan.volume
                        && plan.kind == "disk"
                        && plan.target == "/var/lib/docker"
                    {
                        continue;
                    }
                    match apply_one_mount(plan, tree, &mut on_top) {
                        Ok(mounted) if to_give(plan) => give.push(Given {
                            mounted,
                            uid: plan.uid,
                            gid: plan.gid,
                        }),
                        Ok(_) => {}
                        Err(e) if plan.volume => {
                            return Err(format!("the volume at {}: {e}", plan.target))
                        }
                        Err(e) if keeps_out(plan, &plans) => {
                            return Err(format!(
                                "{} is not mounted, so its files would be in the home volume: {e}",
                                plan.target
                            ))
                        }
                        Err(e) => notice(&format!("{} is not mounted: {}", plan.target, e)),
                    }
                }
                // Last: now everything that can cover them is there.
                for folder in &on_top {
                    folder.put(tree)?;
                }
            }
            Err(e) => diag(&format!("exec-agent: bad NANOSB_MOUNTS: {}", e)),
        }
    }
    Ok(Started { docker, give })
}

/// Start the Docker bootstrap on a background thread so the vsock listener
/// binds immediately: dockerd startup can take tens of seconds and must not
/// delay the exec channel.
fn start_docker(cfg: Option<runtime_config::DockerConfig>) {
    if let Some(cfg) = cfg {
        std::thread::spawn(move || docker::bootstrap(cfg));
    }
}

/// Persistent sessions shared by every connection.
fn registry() -> &'static session::SessionRegistry {
    static REGISTRY: std::sync::OnceLock<session::SessionRegistry> = std::sync::OnceLock::new();
    REGISTRY.get_or_init(session::SessionRegistry::new)
}

static CONN_LIMIT: conn_limit::ConnLimit = conn_limit::ConnLimit::new(conn_limit::MAX_CONNECTIONS);

#[cfg(target_os = "linux")]
fn run(port: u32) -> Result<(), String> {
    // A directory root: the host prepared it, and nothing is moved in it.
    let tree = exec_agent::tree::Tree::open(std::path::Path::new("/"), None, None, notice)
        .map_err(|e| format!("open /: {e}"))?;
    start_docker(apply_startup_config(&tree)?.docker);
    serve_forever(port, || true)
}

/// Serve the exec channel on vsock `port` until the process ends. The host takes
/// the first answer as "the sandbox runs", so nothing is answered until
/// `may_answer` returns, and nothing at all if it says no. A host that connects
/// meanwhile waits in the backlog.
#[cfg(target_os = "linux")]
fn serve_forever(port: u32, may_answer: impl FnOnce() -> bool) -> Result<(), String> {
    diag(&format!("exec-agent: listening on vsock port {}", port));
    // The guest SERVES a vsock listener and the host connects in (libkrun's
    // `listen=true` acceptor bridges the host's unix socket to us).
    let listener = vsock::VsockListener::bind(port)?;
    if !may_answer() {
        return Err("the workload does not run: the exec channel is not served".into());
    }
    std::thread::Builder::new()
        .name("session-reaper".into())
        .spawn(|| loop {
            std::thread::sleep(std::time::Duration::from_secs(1));
            registry().reap(std::time::Instant::now());
        })
        .map_err(|e| format!("spawn reaper: {e}"))?;
    let mut n: u64 = 0;
    loop {
        let (stream, cid) = match listener.accept() {
            Ok(c) => c,
            Err(e) => {
                // EMFILE and friends are transient: back off instead of exiting.
                diag(&format!("exec-agent: {}", e));
                std::thread::sleep(std::time::Duration::from_millis(50));
                continue;
            }
        };
        if !peer::is_host_peer(cid) {
            diag(&format!("exec-agent: rejected vsock peer cid {}", cid));
            drop(stream);
            continue;
        }
        let Some(slot) = CONN_LIMIT.try_acquire() else {
            let w = wire::Writer::new(Box::new(stream), wire::Mode::V1);
            let _ = w.error(conn_limit::BUSY_MESSAGE);
            continue;
        };
        n += 1;
        let spawned = std::thread::Builder::new()
            .name(format!("conn-{n}"))
            .spawn(move || {
                let _slot = slot;
                if let Err(e) = serve::serve(stream, registry()) {
                    diag(&format!("exec-agent: session error: {}", e));
                }
            });
        if let Err(e) = spawned {
            diag(&format!("exec-agent: spawn connection thread: {}", e));
        }
    }
}

#[cfg(not(target_os = "linux"))]
fn run(_port: u32) -> Result<(), String> {
    Err("exec-agent only runs inside a Linux guest".into())
}
