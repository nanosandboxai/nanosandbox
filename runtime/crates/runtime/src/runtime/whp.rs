//! Windows VM driver: native WHP microVMs through libkrun (WIN-38).
//!
//! Each sandbox VM runs in its own boot subprocess (`nanosb-win-vmm`): this
//! executable re-launched with `--spec <run dir>\vm-spec.json`, inside a
//! kill-on-close job. The guest boots from three ext4 disks:
//!
//! | disk       | file                          | contents                                  |
//! |------------|-------------------------------|-------------------------------------------|
//! | `/dev/vda` | `<bundle>\boot.ext4` (rw)     | the exec agent and mount points; rebuilt every boot |
//! | `/dev/vdb` | `<home>\ext4\<digest>.ext4` (ro) | the OCI image (WIN-29), shared         |
//! | `/dev/vdc` | `<disk_dir>\rw.ext4` (rw)     | the sandbox's writes (WIN-30); its size is the disk quota (WIN-31) |
//!
//! The guest init mounts `vda` as `/` and runs `exec-agent boot`, which
//! stacks `vdc` over `vdb` with overlayfs, switches into it, serves the exec
//! channel on the vsock port and execs the workload. The writable disk lives
//! as long as the sandbox: `disk_dir` is the supervisor's sandbox dir, so
//! restarts and supervisor restarts keep it and snapshots copy it;
//! `fresh_rootfs` recreates it on every boot.

use crate::config::{
    ConsoleSpec, ExtraMount, Mount, MountType, RootfsSource, SandboxConfig, WorkspaceMode,
};
use crate::disk_image;
use crate::error::{Error, Result};
use nanosb_win_net::{Gvproxy, GvproxyConfig, Protocol};
use nanosb_win_vmm::{
    ConsoleMode, Disk, DiskFormat, NetLink, Share, VmCommand, VmHandle, VmSpec, VsockBridge,
};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;
use tracing::{debug, info, warn};
use workspace::{Workspace, WS_GUEST_DIR, WS_TAG};

mod workspace;

#[cfg(test)]
use super::disk_boot::GUEST_AGENT;
/// Grace period for a graceful stop before the VM is killed.
const STOP_GRACE: Duration = Duration::from_secs(nanosb_protocol::exec_v2::VM_END_SECS);
/// How long the isolated workspace's last save may go without progress, and
/// how long in all, at a stop or a kill.
const WORKSPACE_IDLE: Duration =
    Duration::from_secs(nanosb_protocol::exec_v2::WORKSPACE_SAVE_IDLE_SECS);
const WORKSPACE_MAX: Duration =
    Duration::from_secs(nanosb_protocol::exec_v2::WORKSPACE_SAVE_MAX_SECS);
/// How long the guest holds the VM up after its workload ended, for the save.
const WORKLOAD_HOLD: Duration = Duration::from_secs(120);

/// How long a kill's save may take in all: then the VM ends.
const KILL_SAVE: Duration = Duration::from_secs(nanosb_protocol::exec_v2::KILL_SAVE_SECS);
/// The exec agent's file name in a staged agent dir or the guest-bin dir.
const AGENT_FILE: &str = "exec-agent";

/// A sandbox's gvproxy and the folder of its sockets. The fields drop in this
/// order: the folder can go only once gvproxy has ended.
struct Network {
    gvproxy: Gvproxy,
    _dir: NetDir,
}

/// Per-sandbox state.
struct WhpSandbox {
    config: SandboxConfig,
    /// The sandbox's private dir (`<home>\bundles\<id>`).
    bundle: PathBuf,
    /// The read-only base image (`vdb`).
    base: PathBuf,
    vm: Option<Arc<Mutex<VmHandle>>>,
    pid: Option<i32>,
    exit_code: Arc<Mutex<Option<i32>>>,
    network: Option<Network>,
    /// The isolated workspace (WIN-43), when the project is cloned into
    /// the guest.
    workspace: Option<Arc<Workspace>>,
    /// Stops the workspace's `auto_sync` watcher.
    ws_stop: Arc<AtomicBool>,
    /// What staging the single files wants the user to know.
    boot_notices: Vec<String>,
    /// What its last save came to.
    work: Option<super::WorkState>,
    /// Saved for the stop under way already ([`WhpRuntime::save_workspace`]).
    saved_for_stop: bool,
    /// The workspace while a save of it runs ([`VmDriver::save_moved`]).
    saving: Option<Arc<Workspace>>,
    /// The sign that this start's workload ran (`RAN_FILE`), on the host.
    ran_sign: Option<PathBuf>,
    /// How long the VM process's log was when this start began: it is one
    /// file for all starts of this supervisor.
    vm_log_from: u64,
    /// See [`super::BootOutput::end_mark`]; `None`: the agent knows none.
    boot_end: Option<String>,
    /// Held while the VM has the user's disk images. The VM ends with this
    /// process (its job), so they never outlast each other.
    disk_locks: Vec<std::fs::File>,
}

/// The Windows driver.
pub struct WhpRuntime {
    sandboxes: Mutex<HashMap<String, WhpSandbox>>,
    deps_dir: PathBuf,
    boot_exe: PathBuf,
}

/// Directory of krun.dll, libkrunfw.dll, krun-init and gvproxy.exe:
/// `NANOSB_DEPS_DIR`, else `<NANOSB_RUNTIME_DIR>\bin` (an installation with
/// its own files, `runtime_config::RUNTIME_DIR_ENV`: the desktop app's
/// version folder keeps every file in `bin\`), else the directory of this
/// executable (the CLI's installed layout keeps everything in
/// `<NANOSB_HOME>\bin`).
fn deps_dir(exe: &Path) -> PathBuf {
    deps_dir_in(
        std::env::var_os("NANOSB_DEPS_DIR").as_deref(),
        crate::config::runtime_dir().as_deref(),
        exe,
    )
}

/// [`deps_dir`] for explicit values.
fn deps_dir_in(deps: Option<&std::ffi::OsStr>, runtime_dir: Option<&Path>, exe: &Path) -> PathBuf {
    if let Some(d) = deps.filter(|v| !v.is_empty()) {
        return PathBuf::from(d);
    }
    if let Some(dir) = runtime_dir {
        return dir.join("bin");
    }
    exe.parent().map(Path::to_path_buf).unwrap_or_default()
}

/// The support files directory of this process: [`deps_dir`] of the running
/// executable. libkrunfw.dll is loaded from here, so the Docker netfilter
/// marker (`runtime::firmware::NETFILTER_MARKER`) is looked up here too.
pub fn support_dir() -> PathBuf {
    deps_dir(&std::env::current_exe().unwrap_or_default())
}

/// Held shared while a start reads the support files of `deps_dir`
/// (krun.dll, libkrunfw.dll and krun-init in the boot process, exec-agent
/// for the boot disk, gvproxy.exe), so an install of a new set, which holds
/// the same lock exclusive while it renames the files into place, never
/// hands a start half of each set: the start waits for the swap and then
/// reads the new set. A folder where the lock file cannot be created
/// (read-only) cannot be swapped either: the start goes on without it.
fn support_files_guard(deps_dir: &Path) -> Option<std::fs::File> {
    let path = deps_dir.join(nanosb_protocol::RUNTIME_SWAP_LOCK_FILE);
    match nanosb_platform::sys::lock_shared(&path) {
        Ok(f) => Some(f),
        Err(e) => {
            debug!("no support files lock {}: {e}", path.display());
            None
        }
    }
}

/// Hold the support files lock of this process's [`support_dir`] shared for
/// as long as the returned guard lives. A supervisor takes it when it starts,
/// before anything else, and keeps it until its first VM start has read every
/// support file: an install's swap burst, which holds the lock exclusive,
/// then waits for a supervisor that already exists even before that
/// supervisor shows up as running (control socket or `state.json`), so an
/// old supervisor never drives a new boot process. A second, shared,
/// acquisition by [`WhpRuntime`]'s own start in the same process is
/// compatible with this one. `None` when the folder can't hold the lock.
pub fn hold_support_files() -> Option<std::fs::File> {
    support_files_guard(&support_dir())
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

/// The network scope gvproxy enforces for the sandbox.
fn gvproxy_scope(scope: crate::config::NetworkScope) -> nanosb_win_net::Scope {
    use crate::config::NetworkScope as S;
    match scope {
        S::Any => nanosb_win_net::Scope::Any,
        S::Public => nanosb_win_net::Scope::Public,
        S::Private => nanosb_win_net::Scope::Private,
        S::Group => nanosb_win_net::Scope::Group,
        S::None => nanosb_win_net::Scope::None,
    }
}

fn unsupported(what: &str) -> Error {
    Error::InvalidConfig(format!("{what} is not supported on Windows yet"))
}

/// Docker-in-microVM (dockerd in the guest on its data disk, `exec-agent`
/// bootstraps it): the checks the libkrun driver makes at create. Bridge mode
/// needs the guest NIC (gvproxy, which every networked Windows sandbox has)
/// and the libkrunfw build with the netfilter overlay (its marker beside
/// libkrunfw.dll).
fn check_docker(config: &SandboxConfig, netfilter: bool) -> Result<()> {
    let Some(docker) = config.docker.as_ref().filter(|d| d.enabled) else {
        return Ok(());
    };
    docker
        .validate()
        .map_err(|e| Error::InvalidConfig(e.to_string()))?;
    if docker.network == crate::config::DockerNetwork::Bridge {
        if !config.network.enabled {
            return Err(Error::InvalidConfig(
                "docker.network=bridge requires network.enabled=true: the bridge needs the \
                 guest NIC. Enable networking or set docker.network=host."
                    .into(),
            ));
        }
        if !netfilter {
            return Err(Error::InvalidConfig(format!(
                "docker.network=bridge requires the netfilter-enabled libkrunfw (marker {} \
                 not found next to libkrunfw.dll); reinstall the runtime deps or set \
                 docker.network=host",
                crate::firmware::NETFILTER_MARKER
            )));
        }
    }
    Ok(())
}

/// The guest env of the Docker config, as the libkrun driver sets it:
/// `NANOSB_DOCKER` (registry credentials moved out of it, into
/// `NANOSB_DOCKER_AUTH` and `DOCKER_CONFIG`) and, when enabled,
/// `DOCKER_HOST`.
fn docker_env(config: &SandboxConfig) -> HashMap<String, String> {
    let mut env = HashMap::new();
    let Some(docker) = config.docker.as_ref() else {
        return env;
    };
    let mut docker = docker.clone();
    docker.move_registry_auths_into_env(&mut env);
    if let Ok(json) = serde_json::to_string(&docker) {
        env.insert("NANOSB_DOCKER".into(), json);
    }
    if docker.enabled {
        env.insert("DOCKER_HOST".into(), format!("unix://{}", docker.socket));
    }
    env
}

use super::disk_boot::BootPlan;
use super::net_dir::NetDir;

/// Map the config's PID-1 command to a boot plan (see
/// [`super::disk_boot::boot_plan`]).
fn boot_plan(config: &SandboxConfig, agent_guest_path: Option<&str>) -> BootPlan {
    let port = config.vsock_socket.as_ref().and(config.vsock_port);
    super::disk_boot::boot_plan(
        config.command.as_deref(),
        &config.command_args,
        agent_guest_path,
        port,
        config.user.as_deref(),
        config.home.as_deref(),
    )
}

/// The guest command line: the agent's boot mode over the three disks
/// (`vda` boot, `vdb` base, `vdc` writable).
fn guest_command(plan: &BootPlan, workdir: &str) -> Vec<String> {
    super::disk_boot::guest_command(
        plan,
        workdir,
        super::disk_boot::DiskRefs {
            lower: "/dev/vdb",
            rw: "/dev/vdc",
        },
        None,
    )
}

/// Guest dir where the shares behind single-file mounts are mounted before
/// the file is bind-mounted to its target.
const FILE_SHARE_DIR: &str = "/.nanosb/mnt";
/// Device letter of the first disk-image mount: `vda` boot, `vdb` base,
/// `vdc` writable layer.
const FIRST_MOUNT_DISK: u8 = b'd';

/// What the VM needs for the sandbox's mounts: virtio-fs shares, extra
/// virtio-blk disks, and the plan `exec-agent boot` applies in the guest
/// (`NANOSB_MOUNTS`, the same schema the Unix driver writes).
#[derive(Debug, Default)]
struct MountLayout {
    shares: Vec<Share>,
    disks: Vec<Disk>,
    plans: Vec<serde_json::Value>,
}

/// A host path as libkrun's virtio-fs and virtio-blk open it: absolute,
/// resolved, without the `\\?\` prefix `canonicalize` adds to drive paths.
fn host_path(p: &Path) -> Result<PathBuf> {
    let c = std::fs::canonicalize(p).map_err(|e| {
        Error::SandboxCreationFailed(format!(
            "Mount path cannot be resolved: {}: {e}",
            p.display()
        ))
    })?;
    let s = c.to_string_lossy();
    Ok(match s.strip_prefix(r"\\?\") {
        Some(rest) if rest.as_bytes().get(1) == Some(&b':') => PathBuf::from(rest),
        _ => c,
    })
}

fn plan(
    target: &str,
    kind: &str,
    tag: Option<&str>,
    source: Option<&str>,
    m: Option<&Mount>,
    readonly: bool,
) -> serde_json::Value {
    let mut o = serde_json::json!({
        "target": target,
        "kind": kind,
        "readonly": readonly,
        // Every share: Windows has no POSIX owner for the host's files, so
        // the guest sees them as root's until they are given to the user.
        "give": matches!(kind, "virtiofs" | "file"),
        // The share's root too, whoever owned it last: krun.dll (patch 0007)
        // reports every file without a stored owner as the root's. Of the
        // runtime's own folders only those that single files are staged in.
        "give_root": kind == "virtiofs"
            && !readonly
            && (!target.starts_with("/.nanosb/")
                || target
                    .strip_prefix(FILE_SHARE_DIR)
                    .is_some_and(|rest| rest.starts_with('/'))),
        "options": m.map(|m| m.options.clone()).unwrap_or_default(),
    });
    if let Some(t) = tag {
        o["tag"] = t.into();
    }
    if let Some(src) = source {
        o["source"] = src.into();
    }
    if let Some(m) = m {
        if let Some(fs) = &m.fstype {
            o["fstype"] = fs.clone().into();
        }
        if let Some(u) = m.uid {
            o["uid"] = u.into();
        }
        if let Some(g) = m.gid {
            o["gid"] = g.into();
        }
        if m.must_work() {
            o["volume"] = true.into();
        }
        if !m.on_top.is_empty() {
            o["on_top"] = m.on_top.clone().into();
        }
        if !m.keep_out.is_empty() {
            o["keep_out"] = m.keep_out.clone().into();
        }
    }
    o
}

/// The disk of the root: the image's own (`overlay`), else one of the user's.
fn root_disk(config: &SandboxConfig, base: &Path) -> Result<Disk> {
    let own = config.rootfs.as_ref().filter(|r| r.is_users_image());
    let format = own.and_then(|r| r.format.as_deref()).unwrap_or("raw");
    Ok(Disk {
        path: base.to_path_buf(),
        read_only: true,
        format: format
            .parse()
            .map_err(|e: nanosb_win_vmm::VmError| Error::InvalidConfig(e.to_string()))?,
    })
}

/// The user's disk images: among the mounts, and as the root.
fn user_images(config: &SandboxConfig) -> Vec<super::disk_locks::Image> {
    let root = config.rootfs.as_ref().filter(|r| r.is_users_image());
    let root = root.and_then(|r| {
        Some(super::disk_locks::Image {
            path: r.path.as_ref()?.into(),
            format: r.format.clone().unwrap_or_else(|| "raw".into()),
            readonly: r.read_only,
            volume: None,
            required: false,
        })
    });
    config
        .mounts
        .iter()
        .filter_map(|m| {
            Some(super::disk_locks::Image {
                path: m.host_path.clone(),
                format: m.disk_image.clone()?,
                readonly: m.readonly && m.volume.is_none(),
                // A sandbox that only reads has a disk of its own.
                volume: m.volume.clone().filter(|_| !m.readonly),
                required: m.required,
            })
        })
        .chain(root)
        .collect()
}

/// Map the config's mounts and the host layer's extra shares (all but the
/// agent, which lives on the boot disk) to devices and a guest plan.
fn mount_layout(mounts: &[Mount], extra: &[ExtraMount]) -> Result<MountLayout> {
    let mut l = MountLayout::default();
    let homes = super::own_folders::homes();
    // A folder of the user's is left as it is.
    let share = |tag: String, host_path: PathBuf, read_only: bool| Share {
        case_sensitive: super::own_folders::is_ours(&host_path, &homes),
        tag,
        host_path,
        read_only,
    };
    for m in mounts {
        let target = m.container_path.as_str();
        if !target.starts_with('/') {
            return Err(Error::InvalidConfig(format!(
                "mount target must be an absolute guest path: {target:?}"
            )));
        }
        if m.mount_type == MountType::Tmpfs {
            l.plans
                .push(plan(target, "tmpfs", None, None, Some(m), m.readonly));
            continue;
        }
        if let Some(format) = m.disk_image.as_deref() {
            let letter = FIRST_MOUNT_DISK + l.disks.len() as u8;
            if letter > b'z' {
                return Err(Error::InvalidConfig("too many disk-image mounts".into()));
            }
            let format: DiskFormat = format
                .parse()
                .map_err(|e: nanosb_win_vmm::VmError| Error::InvalidConfig(e.to_string()))?;
            if format == DiskFormat::Vmdk && !m.readonly {
                // libkrun opens VMDK through imago, which reads VMDK only.
                return Err(Error::InvalidConfig(format!(
                    "VMDK disk images mount read-only (libkrun has no VMDK write support): {target}"
                )));
            }
            l.disks.push(Disk {
                path: host_path(&m.host_path)?,
                // The private disk of a sandbox that only reads a volume may
                // have a journal to replay; the guest mounts it read-only.
                read_only: m.readonly && m.volume.is_none(),
                format,
            });
            // The VMM names each disk `vd<letter>` and libkrun exposes that
            // id as the device's serial: the tag lets the guest find the
            // disk by serial (the Docker data disk), as on Unix.
            let id = format!("vd{}", letter as char);
            let dev = format!("/dev/{id}");
            l.plans.push(plan(
                target,
                "disk",
                Some(&id),
                Some(&dev),
                Some(m),
                m.readonly,
            ));
            continue;
        }
        let host = host_path(&m.host_path)?;
        let tag = format!("mount{}", l.shares.len());
        if m.file || host.is_file() {
            // Share the file's own directory (`file_mounts::stage`), then bind
            // the file over the target.
            let (dir, name) = match (host.parent(), host.file_name()) {
                (Some(d), Some(n)) => (d.to_path_buf(), n.to_string_lossy().to_string()),
                _ => {
                    return Err(Error::InvalidConfig(format!(
                        "file mount without a parent directory: {}",
                        host.display()
                    )))
                }
            };
            let staged = format!("{FILE_SHARE_DIR}/{tag}");
            let mut folder = plan(&staged, "virtiofs", Some(&tag), None, None, m.readonly);
            if !m.readonly {
                // The file's owner, for when a save on the host drops it.
                for (key, id) in [("uid", m.uid), ("gid", m.gid)] {
                    if let Some(id) = id {
                        folder[key] = id.into();
                    }
                }
            }
            l.plans.push(folder);
            l.plans.push(plan(
                target,
                "file",
                None,
                Some(&format!("{staged}/{name}")),
                Some(m),
                m.readonly,
            ));
            l.shares.push(share(tag, dir, m.readonly));
        } else {
            l.plans.push(plan(
                target,
                "virtiofs",
                Some(&tag),
                None,
                Some(m),
                m.readonly,
            ));
            l.shares.push(share(tag, host, m.readonly));
        }
    }
    for em in extra.iter().filter(|e| e.tag != "agent") {
        if l.shares.iter().any(|s| s.tag == em.tag) {
            return Err(Error::InvalidConfig(format!(
                "duplicate share tag '{}'",
                em.tag
            )));
        }
        l.plans.push(plan(
            &em.target,
            "virtiofs",
            Some(&em.tag),
            None,
            None,
            em.readonly,
        ));
        l.shares.push(share(
            em.tag.clone(),
            host_path(Path::new(&em.host_path))?,
            em.readonly,
        ));
    }
    l.plans = super::disk_boot::volumes_first(std::mem::take(&mut l.plans));
    Ok(l)
}

/// The project's mounts: an isolated workspace replaces any share at the
/// mount point (the host layer plans the project dir there) with the
/// bundle exchange share; a shared one shares the project dir at the mount
/// point unless the host layer already does.
fn workspace_mounts(
    config: &SandboxConfig,
    ws: Option<&Workspace>,
    mut extra: Vec<ExtraMount>,
) -> Vec<ExtraMount> {
    let Some(p) = &config.project else {
        return extra;
    };
    let norm = |t: &str| t.trim_end_matches('/').to_string();
    let mp = norm(&p.mount_point);
    match ws {
        Some(ws) => {
            extra.retain(|m| m.tag == "agent" || norm(&m.target) != mp);
            extra.push(ExtraMount {
                tag: WS_TAG.into(),
                host_path: ws.dir.to_string_lossy().into_owned(),
                target: WS_GUEST_DIR.into(),
                readonly: false,
                give: false,
            });
        }
        None => {
            if !extra.iter().any(|m| norm(&m.target) == mp) {
                extra.insert(
                    0,
                    ExtraMount {
                        tag: "workspace".into(),
                        host_path: p.path.to_string_lossy().into_owned(),
                        target: p.mount_point.clone(),
                        readonly: false,
                        give: false,
                    },
                );
            }
        }
    }
    extra
}

/// The share `mount_add` links live mounts into (the supervisor's
/// `<sandbox dir>\hot`).
const HOT_TAG: &str = "nanosb-hot";
const HOT_GUEST_DIR: &str = "/.nanosb/hot";
/// In the hot share, followed by this start's own token: not empty once the
/// workload's program runs. Only root can write there in the guest. A file of an
/// earlier start that could not be deleted has another name.
const RAN_FILE: &str = "workload-ran-";

/// The VM process's own folder in a sandbox's `bundle`.
fn run_dir(bundle: &Path) -> PathBuf {
    bundle.join("run")
}

/// The VM process's log: libkrun's, with the guest kernel's console in it.
fn vm_log(bundle: &Path) -> PathBuf {
    run_dir(bundle).join(nanosb_win_vmm::LOG_FILE)
}

/// The name of the sign for the start that happens now.
fn ran_file() -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    format!("{RAN_FILE}{}-{}", std::process::id(), now.as_nanos())
}

/// The agent copy `exec-agent boot` keeps in the guest's tmpfs (`/.nanosb`).
const GUEST_RELAY_AGENT: &str = "/.nanosb/exec-agent";

/// gvproxy DNS zones for the config's `dns_zones` (name -> IPv4 address).
fn dns_zones(config: &SandboxConfig) -> Result<Vec<nanosb_win_net::DnsZone>> {
    let mut names = Vec::new();
    for (name, ip) in &config.network.dns_zones {
        let ip: std::net::Ipv4Addr = ip.parse().map_err(|_| {
            Error::InvalidConfig(format!("DNS zone {name}: {ip:?} is not an IPv4 address"))
        })?;
        names.push((name.as_str(), ip));
    }
    names.sort();
    Ok(nanosb_win_net::dns_zones_for(names))
}

/// The environment of the guest's boot. `own_folder`: the user's own folder it works
/// in, for whose git it gets settings; they hold the user's own of that name too, and
/// so go over them.
fn boot_env(config: &SandboxConfig, own_folder: Option<&Path>) -> HashMap<String, String> {
    let mut env: HashMap<String, String> = guest_env(config).into_iter().collect();
    if let Some(folder) = own_folder {
        env.extend(workspace::folder_git_env(folder, &config.env));
    }
    env
}

/// Guest environment: the config's variables plus what the libkrun driver
/// adds in next mode and the agent's startup config.
fn guest_env(config: &SandboxConfig) -> BTreeMap<String, String> {
    let mut env: BTreeMap<String, String> = config
        .env
        .iter()
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    let mut default = |k: &str, v: String| {
        env.entry(k.to_string()).or_insert(v);
    };
    default(
        "PATH",
        "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin".into(),
    );
    default(
        "HOME",
        config.home.clone().unwrap_or_else(|| "/root".into()),
    );
    default("TERM", "xterm-256color".into());
    default("COLORTERM", "truecolor".into());
    default("COLORFGBG", "15;0".into());
    if let Some((name, folder)) = crate::config::claude_folder_env(&config.mounts) {
        default(name, folder);
    }
    if let Some(h) = &config.hostname {
        env.insert("NANOSB_HOSTNAME".into(), h.clone());
    }
    env.insert(
        "NANOSB_SECURITY_PROFILE".into(),
        config.security_profile.clone(),
    );
    env.insert(
        "NANOSB_RLIMITS".into(),
        serde_json::to_string(&config.rlimits).unwrap_or_else(|_| "[]".into()),
    );
    // The guest's process limit (`exec-agent boot` puts everything it starts
    // in a pids cgroup); 0 = no limit.
    if config.max_pids > 0 {
        env.insert("NANOSB_PIDS_MAX".into(), config.max_pids.to_string());
    }
    env
}

/// The WHP support files (libkrun, its kernel, the guest init) missing from
/// the deps dir, or `None` when all are there.
pub fn missing_support_files() -> Option<String> {
    let exe = std::env::current_exe().ok()?;
    let dir = deps_dir(&exe);
    let missing: Vec<&str> = [
        nanosb_win_vmm::spec::KRUN_DLL,
        nanosb_win_vmm::spec::KRUNFW_DLL,
        nanosb_win_vmm::spec::KRUN_INIT,
    ]
    .into_iter()
    .filter(|f| !dir.join(f).is_file())
    .collect();
    (!missing.is_empty()).then(|| {
        format!(
            "WHP support files missing from {} (set NANOSB_DEPS_DIR): {}",
            dir.display(),
            missing.join(", ")
        )
    })
}

impl WhpRuntime {
    pub fn new() -> Result<Self> {
        if let Some(msg) = missing_support_files() {
            return Err(Error::UnsupportedPlatform { platform: msg });
        }
        let boot_exe = std::env::current_exe()?;
        let deps_dir = deps_dir(&boot_exe);
        Ok(Self {
            sandboxes: Mutex::new(HashMap::new()),
            deps_dir,
            boot_exe,
        })
    }

    /// The host path of the exec agent to put on the boot disk: the agent
    /// the host layer staged for this sandbox (the `agent` extra mount), else
    /// `NANOSB_GUEST_BIN_DIR`, else `<home>\guest-bin`, else the support
    /// files dir and the directory of this executable (the release zip ships
    /// the agent as `bin\exec-agent`; see `deploy::exec_agent_candidates`).
    fn agent_host_path(
        bundle: &Path,
        extra_mounts: &[ExtraMount],
        guest_bin_env: Option<PathBuf>,
        install_dirs: &[&Path],
    ) -> PathBuf {
        if let Some(m) = extra_mounts.iter().find(|m| m.tag == "agent") {
            return Path::new(&m.host_path).join(AGENT_FILE);
        }
        if let Some(d) = guest_bin_env {
            return d.join(AGENT_FILE);
        }
        // <home>\bundles\<id> -> <home>\guest-bin
        let guest_bin = bundle
            .parent()
            .and_then(Path::parent)
            .map(|h| h.join("guest-bin").join(AGENT_FILE))
            .unwrap_or_else(|| PathBuf::from(AGENT_FILE));
        std::iter::once(guest_bin.clone())
            .chain(install_dirs.iter().map(|d| d.join(AGENT_FILE)))
            .find(|p| p.is_file())
            .unwrap_or(guest_bin)
    }

    /// Poll the VM; records the exit code once it has exited.
    fn refresh(sb: &mut WhpSandbox) -> Option<i32> {
        if let Some(code) = *lock(&sb.exit_code) {
            return Some(code);
        }
        let vm = sb.vm.as_ref()?;
        let code = match lock(vm).try_wait() {
            Ok(Some(code)) => code,
            Ok(None) => return None,
            Err(e) => {
                warn!("VM boot failed: {e}");
                nanosb_win_vmm::EXIT_BOOT_FAILED
            }
        };
        *lock(&sb.exit_code) = Some(code);
        drop(sb.network.take());
        Some(code)
    }

    fn create_impl(&self, id: &str, config: &SandboxConfig, bundle: Option<&Path>) -> Result<()> {
        let rootfs = config.rootfs.as_ref().ok_or_else(|| {
            Error::InvalidConfig(
                "Windows sandboxes boot from a disk image; none was prepared".into(),
            )
        })?;
        if rootfs.source != RootfsSource::DiskImage {
            return Err(unsupported("a directory rootfs"));
        }
        rootfs.check_users_image().map_err(Error::InvalidConfig)?;
        let base = PathBuf::from(
            rootfs
                .path
                .as_deref()
                .ok_or_else(|| Error::InvalidConfig("disk-image rootfs without a path".into()))?,
        );
        if !base.is_file() {
            return Err(Error::SandboxCreationFailed(format!(
                "disk image not found: {}",
                base.display()
            )));
        }
        root_disk(config, &base)?;
        let bundle = bundle
            .map(Path::to_path_buf)
            .ok_or_else(|| Error::InvalidConfig("Windows sandboxes need a bundle dir".into()))?;
        check_docker(config, crate::firmware::docker_netfilter_supported())?;
        // Fail at create, not at boot, on a mount or a network setting that
        // cannot be applied.
        mount_layout(&config.mounts, &[])?;
        super::ports_to_publish(&config.network.port_mappings)?;
        dns_zones(config)?;
        let workspace = match (&config.project, config.workspace_mode) {
            (Some(p), WorkspaceMode::Isolated) => {
                let mut ws = Workspace::new(p, id, &bundle)?;
                ws.sandbox_dir = config.disk_dir.clone();
                if ws.auto_sync && config.vsock_socket.is_none() {
                    return Err(Error::InvalidConfig(
                        "workspace auto_sync needs the exec channel".into(),
                    ));
                }
                Some(Arc::new(ws))
            }
            (Some(p), WorkspaceMode::Shared) => {
                host_path(&p.path)?;
                if !p.mount_point.starts_with('/') {
                    return Err(Error::InvalidConfig(format!(
                        "workspace mount point must be an absolute guest path: {:?}",
                        p.mount_point
                    )));
                }
                None
            }
            (None, _) => None,
        };
        std::fs::create_dir_all(&bundle)?;
        info!(
            "Created WHP sandbox '{}' (base {}, dir {})",
            id,
            base.display(),
            bundle.display()
        );
        lock(&self.sandboxes).insert(
            id.to_string(),
            WhpSandbox {
                config: config.clone(),
                bundle,
                base,
                vm: None,
                pid: None,
                exit_code: Arc::new(Mutex::new(None)),
                network: None,
                workspace,
                ws_stop: Arc::new(AtomicBool::new(false)),
                boot_notices: Vec::new(),
                work: None,
                saved_for_stop: false,
                saving: None,
                ran_sign: None,
                vm_log_from: 0,
                boot_end: None,
                disk_locks: Vec::new(),
            },
        );
        Ok(())
    }

    /// Before a start: a run that was killed may have the sandbox's ports for a moment
    /// more. Not while the other sandboxes wait for the lock.
    fn wait_for_ports(&self, id: &str) -> Result<()> {
        let (network, ports) = {
            let mut map = lock(&self.sandboxes);
            // (The start itself says what is wrong with one that is not there, or runs.)
            let Some(sb) = map.get_mut(id) else {
                return Ok(());
            };
            if sb.vm.is_some() && Self::refresh(sb).is_none() {
                return Ok(());
            }
            let asked = match sb.config.network.enabled {
                true => &sb.config.network.port_mappings[..],
                false => &[],
            };
            let ports = super::ports_to_publish(asked)?;
            (sb.network.take(), ports)
        };
        // Its own last run's goes first.
        drop(network);
        super::wait_for_ports(&ports, super::PUBLISH_WITHIN);
        Ok(())
    }

    fn start_impl(
        &self,
        id: &str,
        console: Option<ConsoleSpec>,
        extra_mounts: Vec<ExtraMount>,
    ) -> Result<()> {
        self.wait_for_ports(id)?;
        let mut map = lock(&self.sandboxes);
        let sb = map
            .get_mut(id)
            .ok_or_else(|| Error::SandboxNotFound(id.to_string()))?;
        if sb.vm.is_some() && Self::refresh(sb).is_none() {
            return Err(Error::InvalidState(format!(
                "sandbox {id} is already running"
            )));
        }
        let config = sb.config.clone();
        // Until the boot process is ready and gvproxy runs (end of scope).
        let _support_files = support_files_guard(&self.deps_dir);
        let agent_mount = extra_mounts.iter().find(|m| m.tag == "agent");
        let agent_guest = agent_mount.map(|m| format!("{}/{AGENT_FILE}", m.target));

        // Disks.
        let boot_disk = sb.bundle.join("boot.ext4");
        let exe_dir = self.boot_exe.parent().unwrap_or(Path::new(""));
        let guest_bin_env = std::env::var_os("NANOSB_GUEST_BIN_DIR")
            .filter(|d| !d.is_empty())
            .map(PathBuf::from);
        let agent = Self::agent_host_path(
            &sb.bundle,
            &extra_mounts,
            guest_bin_env,
            &[&self.deps_dir, exe_dir],
        );
        let t_start = std::time::Instant::now();
        let patches = disk_image::create_boot_disk(&boot_disk, &agent, &config.patches)?;
        let t_boot_disk = t_start.elapsed();
        // The writable disk enforces the disk quota by its size (WIN-31).
        // It lives in the supervisor's sandbox dir when there is one, so
        // stop/start keeps it and snapshots copy it. Spare empty writable
        // disks live next to the base images (same volume as the sandboxes,
        // so taking one is a rename).
        let disk_dir = config.disk_dir.clone().unwrap_or_else(|| sb.bundle.clone());
        // (Not in a folder of the user's.)
        let users = config.rootfs.as_ref().is_some_and(|r| r.is_users_image());
        let base_dir = sb.base.parent().filter(|_| !users);
        let spare_dir = base_dir.map(Path::to_path_buf);
        let format = config.rootfs.as_ref().and_then(|r| r.format.as_deref());
        let mark = users
            .then(|| super::root_mark::mark_of(&sb.base, format.unwrap_or("raw")))
            .transpose()?;
        let over = mark.map(|mark| (sb.base.as_path(), mark));
        let (rw_disk, rw_bytes) = super::disk_boot::prepare_writable_disk(
            id,
            &disk_dir,
            config.disk_quota_mb,
            config.fresh_rootfs,
            spare_dir.as_deref(),
            over,
        )?;
        let t_rw_disk = t_start.elapsed();

        let run_dir = run_dir(&sb.bundle);
        std::fs::create_dir_all(&run_dir)?;
        sb.vm_log_from = std::fs::metadata(vm_log(&sb.bundle)).map_or(0, |m| m.len());
        let tty = console.as_ref().is_some_and(|c| c.tty);
        let plan = boot_plan(&config, agent_guest.as_deref());
        let mut spec = VmSpec::new(&boot_disk, guest_command(&plan, &config.workdir), &run_dir);
        spec.cpus = u8::try_from(config.cpus.max(1)).unwrap_or(u8::MAX);
        spec.memory_mib = config.memory_mb;
        if let Some(ws) = &sb.workspace {
            ws.bundle_host()?;
            spec.env.insert("NANOSB_WORKSPACE".into(), ws.guest_plan());
        }
        sb.boot_end = config
            .hears_boot
            .then(|| super::disk_boot::boot_end_mark(&agent))
            .flatten();
        let mut extra_mounts = workspace_mounts(&config, sb.workspace.as_deref(), extra_mounts);
        // Live mounts (`mount_add`) link host dirs into this share with
        // junctions; links of an earlier boot are gone in the guest, so
        // they go here too (removing a junction leaves its target alone).
        if let Some(dir) = &config.disk_dir {
            let hot = dir.join("hot");
            if let Ok(entries) = std::fs::read_dir(&hot) {
                for e in entries.flatten() {
                    let _ = std::fs::remove_dir(e.path());
                    let _ = std::fs::remove_file(e.path());
                }
            }
            std::fs::create_dir_all(&hot)?;
            extra_mounts.push(ExtraMount {
                tag: HOT_TAG.into(),
                host_path: hot.to_string_lossy().into_owned(),
                target: HOT_GUEST_DIR.into(),
                readonly: false,
                give: false,
            });
            let sign = ran_file();
            spec.env.insert(
                runtime_config::WORKLOAD_RAN_ENV.into(),
                format!("{HOT_GUEST_DIR}/{sign}"),
            );
            // Its work is on the guest's disk alone: the VM stays up after
            // the workload for the host to save it.
            if sb.workspace.is_some() && sb.config.command.is_some() {
                spec.env.insert(
                    runtime_config::WORKLOAD_HOLD_ENV.into(),
                    WORKLOAD_HOLD.as_secs().to_string(),
                );
            }
            let with = |suffix: &str| hot.join(format!("{sign}{suffix}"));
            let _ = std::fs::remove_file(with(runtime_config::WORKLOAD_ENDED_SUFFIX));
            let _ = std::fs::remove_file(with(runtime_config::WORKLOAD_RELEASE_SUFFIX));
            sb.ran_sign = Some(hot.join(sign));
        }
        super::file_mounts::sweep(&sb.bundle);
        let files = super::file_mounts::files_dir(&sb.bundle);
        let staged = super::file_mounts::stage(&config.mounts, &files)
            .map_err(Error::SandboxCreationFailed)?;
        sb.boot_notices = staged.notices;
        // A new run: its work is saved anew.
        sb.work = None;
        sb.saved_for_stop = false;
        let layout = mount_layout(&staged.mounts, &extra_mounts)?;
        sb.disk_locks.clear();
        let locks = super::disk_locks::acquire(&user_images(&config), config.disk_dir.as_deref())
            .map_err(Error::SandboxCreationFailed)?;
        sb.boot_notices.extend(locks.notices);
        sb.disk_locks = locks.files;
        spec.disks = vec![root_disk(&config, &sb.base)?, Disk::raw(rw_disk, false)];
        spec.disks.extend(layout.disks);
        spec.shares = layout.shares;
        spec.console = if tty {
            ConsoleMode::Tty { cols: 80, rows: 24 }
        } else {
            ConsoleMode::Pipes
        };
        // Not for a clone of the app's, which has settings of its own.
        let own_folder = config.project.as_ref().filter(|p| {
            let at = |m: &&ExtraMount| {
                m.target.trim_end_matches('/') == p.mount_point.trim_end_matches('/')
            };
            sb.workspace.is_none()
                && extra_mounts
                    .iter()
                    .find(at)
                    .is_some_and(|m| Path::new(&m.host_path) == p.path)
        });
        let own_folder = own_folder.map(|p| p.path.as_path());
        spec.env.extend(boot_env(&config, own_folder));
        spec.env.extend(docker_env(&config));
        spec.env
            .extend(super::disk_boot::patches_env(&patches, &config.scripts));
        // (After the sandbox's own variables: it is ours to say.)
        spec.env.remove(runtime_config::BOOT_END_ENV);
        if let Some(mark) = &sb.boot_end {
            spec.env
                .insert(runtime_config::BOOT_END_ENV.into(), mark.clone());
        }
        if config.network.enabled && !config.network.dns.is_empty() {
            spec.env
                .insert("NANOSANDBOX_DNS".into(), config.network.dns.join(","));
        }
        if !layout.plans.is_empty() {
            spec.env.insert(
                "NANOSB_MOUNTS".into(),
                serde_json::Value::Array(layout.plans).to_string(),
            );
        }
        spec.workdir = Some("/".into());
        spec.deps_dir = Some(self.deps_dir.clone());
        if let (Some(sock), Some(port)) = (&config.vsock_socket, plan.port) {
            let _ = std::fs::remove_file(sock);
            spec.vsock.push(VsockBridge {
                guest_port: port,
                endpoint: PathBuf::from(sock),
            });
        }

        let t_plan = t_start.elapsed();
        // Network: one gvproxy per sandbox.
        drop(sb.network.take());
        let network = if config.network.enabled {
            let dir = NetDir::new(&run_dir, &std::env::temp_dir(), id)
                .map_err(Error::SandboxCreationFailed)?;
            let mut gv_cfg = GvproxyConfig::new(self.deps_dir.join("gvproxy.exe"), dir.path());
            gv_cfg.scope = gvproxy_scope(config.network.scope);
            let gv = Gvproxy::start(&gv_cfg)
                .map_err(|e| Error::RuntimeNotAvailable(format!("gvproxy: {e}")))?;
            for zone in dns_zones(&config)? {
                gv.api().add_dns_zone(&zone).map_err(|e| {
                    Error::SandboxCreationFailed(format!("DNS zone {}: {e}", zone.name))
                })?;
            }
            // Before the workload does anything. (The gvproxy is this start's own.)
            for (host, guest, proto) in super::ports_to_publish(&config.network.port_mappings)? {
                let transport = match proto {
                    "udp" => Protocol::Udp,
                    _ => Protocol::Tcp,
                };
                gv.expose(host, guest, transport).map_err(|e| {
                    Error::SandboxCreationFailed(format!(
                        "port {host} ({proto}) can't be published on 127.0.0.1: {e}"
                    ))
                })?;
            }
            spec.net = Some(NetLink {
                socket: gv.vm_link().to_path_buf(),
                mac: nanosb_win_net::GUEST_MAC,
            });
            Some(Network {
                gvproxy: gv,
                _dir: dir,
            })
        } else {
            None
        };

        let t_net = t_start.elapsed();
        let mut cmd = VmCommand::new(spec).boot_exe(&self.boot_exe);
        match &console {
            Some(c) => {
                cmd = cmd
                    .stdin(nanosb_platform::pipe::stdio_from_id(c.stdin_fd)?)
                    .stdout(nanosb_platform::pipe::stdio_from_id(c.stdout_fd)?);
                cmd = cmd.stderr(if tty {
                    Stdio::null()
                } else {
                    nanosb_platform::pipe::stdio_from_id(c.stderr_fd)?
                });
            }
            None => {
                cmd = cmd
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null());
            }
        }
        let handle = cmd
            .spawn()
            .map_err(|e| Error::SandboxCreationFailed(format!("start VM: {e}")))?;
        let pid = handle.pid() as i32;
        info!("Started WHP VM for sandbox '{}' (pid {})", id, pid);
        // Files of a shared folder that an earlier, interrupted start moved aside.
        sb.boot_notices.extend(handle.notices());
        if let Some(ws) = &sb.workspace {
            // Not first at its stop, when the work is there.
            let saves = matches!(ws.repo, workspace::HostRepo::WorkTree(_));
            let old = saves.then(workspace::old_git).flatten();
            sb.boot_notices.extend(old.map(|why| format!("{why}.")));
            sb.boot_notices.extend(ws.saved_elsewhere());
        }
        // The next start of this size takes a spare instead of building one.
        if let Some(dir) = spare_dir {
            std::thread::spawn(move || {
                if let Err(e) = disk_image::make_spare_writable_disk(&dir, rw_bytes) {
                    debug!("spare writable disk: {e}");
                }
            });
        }
        info!(
            "WHP start of '{id}' (ms since start): boot disk {}, writable disk {}, plan {}, network {}, VM ready {}",
            t_boot_disk.as_millis(),
            t_rw_disk.as_millis(),
            t_plan.as_millis(),
            t_net.as_millis(),
            t_start.elapsed().as_millis()
        );

        sb.vm = Some(Arc::new(Mutex::new(handle)));
        sb.pid = Some(pid);
        sb.exit_code = Arc::new(Mutex::new(None));
        sb.network = network;
        sb.ws_stop.store(true, Ordering::SeqCst);
        sb.ws_stop = Arc::new(AtomicBool::new(false));
        if let (Some(ws), Some(sock)) = (&sb.workspace, &config.vsock_socket) {
            if ws.auto_sync {
                workspace::watch(
                    ws.clone(),
                    PathBuf::from(sock),
                    sb.exit_code.clone(),
                    sb.ws_stop.clone(),
                );
            }
        }
        Ok(())
    }

    /// Move workspace changes both ways now (the isolated workspace's
    /// explicit sync, whatever `auto_sync` says). Returns the project ref
    /// the sandbox branch was written to.
    pub fn sync_workspace(&self, id: &str) -> Result<String> {
        let (ws, sock) = {
            let map = lock(&self.sandboxes);
            let sb = map
                .get(id)
                .ok_or_else(|| Error::SandboxNotFound(id.to_string()))?;
            (sb.workspace.clone(), sb.config.vsock_socket.clone())
        };
        let ws = ws.ok_or_else(|| {
            Error::InvalidState(format!("sandbox {id} has no isolated workspace"))
        })?;
        let sock =
            sock.ok_or_else(|| Error::InvalidState(format!("sandbox {id} has no exec channel")))?;
        ws.sync(&crate::exec::ExecClient::new(sock).with_io_timeout(Duration::from_secs(60)))
    }

    /// Graceful stop: save the isolated workspace (the guest must still write
    /// for it), then flush the guest's disks and hold them (`FLUSH`), then ask
    /// the boot process to stop (exit 143).
    /// What is not committed yet, and the last commits, reach the project: the
    /// sandbox may be removed next. A stop goes on as long as the host moves
    /// on ([`Workspace::moved`]); a kill has [`KILL_SAVE`] in all; `cancel`
    /// (a second kill) ends it at once. A save that ends early is waited for
    /// before the VM goes. What it came to is recorded.
    fn save_workspace(
        &self,
        id: &str,
        ws: &Arc<Workspace>,
        sock: &str,
        kill: bool,
        cancel: &dyn Fn() -> bool,
    ) {
        if let Some(sb) = lock(&self.sandboxes).get_mut(id) {
            // Never again in one run ([`super::WorkState::stands`]).
            if matches!(sb.work, Some(super::WorkState::Saved { .. })) {
                sb.saved_for_stop = true;
                return;
            }
            sb.saving = Some(ws.clone());
        }
        let saving = ws.clone();
        let moving = ws.clone();
        let max = if kill { KILL_SAVE } else { WORKSPACE_MAX };
        let saved = crate::exec::ExecClient::new(sock).while_moving(
            WORKSPACE_IDLE,
            max,
            move || moving.moved(),
            cancel,
            move |client| Ok(saving.save(client, kill)),
        );
        let state = match saved {
            Ok(Ok(s)) if !s.left.is_empty() => super::WorkState::Stuck(s.left.join("; ")),
            Ok(Ok(s)) if s.head.is_empty() => {
                super::WorkState::Unsaved("the sandbox has no branch".into())
            }
            Ok(Ok(s)) => super::WorkState::Saved {
                head: s.head,
                to: s.to,
                ignored: s.ignored,
                more: s.more,
            },
            Ok(Err(e)) => super::WorkState::Unsaved(e.to_string()),
            Err(e) => {
                ws.give_up();
                super::WorkState::Unsaved(e.to_string())
            }
        };
        // Nothing runs there any more, so nothing is written after the save: the disks
        // are held for the VM's end, whatever asks for it. (A kill's flush follows. One
        // that failed is told by the stop's own, which comes too.)
        if matches!(state, super::WorkState::Saved { .. }) && !kill {
            let within = crate::exec::FLUSH_WITHIN;
            if let Err(e) = crate::exec::flush_guest(Path::new(sock), true, within) {
                warn!("the disks after the workspace's save: {e}");
            }
        }
        let mut map = lock(&self.sandboxes);
        let Some(sb) = map.get_mut(id) else { return };
        sb.saving = None;
        if let super::WorkState::Unsaved(why) | super::WorkState::Stuck(why) = &state {
            warn!("workspace save: {why}");
            // Told with the sandbox's state.
            sb.boot_notices.push(ws.unsaved_notice(why));
        }
        // A save that was ended early leaves the stop's own to come.
        sb.saved_for_stop = state.stands(cancel());
        sb.work = Some(state);
    }

    fn stop_impl(&self, id: &str) -> Result<()> {
        let (vm, exit_slot, sock, ws) = {
            let map = lock(&self.sandboxes);
            let sb = map
                .get(id)
                .ok_or_else(|| Error::SandboxNotFound(id.to_string()))?;
            sb.ws_stop.store(true, Ordering::SeqCst);
            match &sb.vm {
                Some(vm) => (
                    vm.clone(),
                    sb.exit_code.clone(),
                    sb.config.vsock_socket.clone(),
                    sb.workspace.clone(),
                ),
                None => return Ok(()),
            }
        };
        if lock(&exit_slot).is_some() {
            return Ok(());
        }
        // Already gone (killed, or the workload ended): record the code and
        // skip the guest sync, which could only time out.
        let exited = match lock(&vm).try_wait() {
            Ok(Some(code)) => Some(code),
            Ok(None) => None,
            Err(e) => {
                warn!("VM boot failed: {e}");
                Some(nanosb_win_vmm::EXIT_BOOT_FAILED)
            }
        };
        if let Some(code) = exited {
            *lock(&exit_slot) = Some(code);
            if let Some(sb) = lock(&self.sandboxes).get_mut(id) {
                drop(sb.network.take());
            }
            return Ok(());
        }
        if let Some(sock) = sock {
            // Each limited in all: the guest decides how long it takes to
            // answer, and a stop must not wait for ever.
            // Saved for this stop already (`save_work`), or now.
            let done = lock(&self.sandboxes)
                .get_mut(id)
                .is_some_and(|sb| std::mem::take(&mut sb.saved_for_stop));
            if let Some(ws) = ws.filter(|_| !done) {
                self.save_workspace(id, &ws, &sock, false, &|| false);
            }
            let within = crate::exec::FLUSH_WITHIN;
            if let Err(e) = crate::exec::flush_guest(Path::new(&sock), true, within) {
                let notice = crate::exec::flush_notice("stop", &e);
                warn!("{notice}");
                if let Some(sb) = lock(&self.sandboxes).get_mut(id) {
                    sb.boot_notices.push(notice);
                }
            }
        }
        let code = lock(&vm)
            .stop(true, STOP_GRACE)
            .unwrap_or(nanosb_win_vmm::EXIT_KILLED);
        *lock(&exit_slot) = Some(code);
        if let Some(sb) = lock(&self.sandboxes).get_mut(id) {
            drop(sb.network.take());
        }
        let files = lock(&self.sandboxes)
            .get(id)
            .map(|sb| super::file_mounts::files_dir(&sb.bundle));
        if let Some(Err(e)) = files.map(|f| super::file_mounts::clear(&f)) {
            warn!("staged files of sandbox '{id}': {e}");
        }
        info!("Stopped WHP VM for sandbox '{}' (exit {})", id, code);
        Ok(())
    }
}

#[async_trait::async_trait]
impl super::VmDriver for WhpRuntime {
    fn name(&self) -> &'static str {
        "whp"
    }

    async fn create(
        &self,
        id: &str,
        config: &SandboxConfig,
        bundle_path: Option<&Path>,
    ) -> Result<()> {
        self.create_impl(id, config, bundle_path)
    }

    async fn start(&self, id: &str) -> Result<()> {
        self.start_impl(id, None, Vec::new())
    }

    async fn start_next(
        &self,
        id: &str,
        console: Option<ConsoleSpec>,
        extra_mounts: Vec<ExtraMount>,
    ) -> Result<()> {
        self.start_impl(id, console, extra_mounts)
    }

    fn expose_port_to(
        &self,
        id: &str,
        port: u16,
        remote_host: &str,
    ) -> std::result::Result<(), String> {
        let guest = nanosb_win_net::GUEST_IP.to_string();
        let loopback = matches!(remote_host, "127.0.0.1" | "localhost");
        if remote_host != guest && !loopback {
            return Err(format!(
                "forwarding to {remote_host} is not supported (the guest's address or its loopback)"
            ));
        }
        let sock = {
            let map = lock(&self.sandboxes);
            let sb = map
                .get(id)
                .ok_or_else(|| format!("sandbox {id} not found"))?;
            let network = sb
                .network
                .as_ref()
                .ok_or_else(|| format!("sandbox {id} has no network"))?;
            network
                .gvproxy
                .expose(port, port, Protocol::Tcp)
                .map_err(|e| e.to_string())?;
            sb.config.vsock_socket.clone()
        };
        if !loopback {
            return Ok(());
        }
        // A server bound to the guest's loopback (an OAuth callback) is not
        // reachable at the guest's address, where the sidecar delivers the
        // connection: relay it inside the guest (exec-agent relay).
        let sock = sock.ok_or_else(|| {
            format!("sandbox {id} has no exec channel to relay to the guest's loopback")
        })?;
        let listen = format!("{guest}:{port}");
        let target = format!("127.0.0.1:{port}");
        let out = crate::exec::ExecClient::new(&sock)
            .with_io_timeout(Duration::from_secs(10))
            .exec_with(
                GUEST_RELAY_AGENT,
                &["relay", &listen, &target],
                crate::exec::ExecOptions::new().agent_identity(true),
            )
            .map_err(|e| format!("start the guest relay: {e}"))?;
        if out.exit_code != 0 {
            return Err(format!(
                "guest relay {listen} -> {target} exited {}: {}",
                out.exit_code,
                out.stderr.trim()
            ));
        }
        Ok(())
    }

    fn guest_ip(&self, id: &str) -> Option<String> {
        let map = lock(&self.sandboxes);
        map.get(id)
            .filter(|sb| sb.config.network.enabled)
            .map(|_| nanosb_win_net::GUEST_IP.to_string())
    }

    fn is_vm_running(&self, id: &str) -> bool {
        let mut map = lock(&self.sandboxes);
        map.get_mut(id)
            .is_some_and(|sb| sb.vm.is_some() && Self::refresh(sb).is_none())
    }

    fn vm_pid(&self, id: &str) -> Option<i32> {
        lock(&self.sandboxes).get(id).and_then(|sb| sb.pid)
    }

    /// The guest says so in the hot share (`RAN_FILE`). Without that share (no
    /// supervisor) only exit code 0 is certain: 125 and others can be the
    /// boot's own failure.
    fn workload_ran(&self, id: &str) -> bool {
        let sign = lock(&self.sandboxes)
            .get(id)
            .and_then(|sb| sb.ran_sign.clone());
        match sign {
            Some(p) => std::fs::metadata(p).is_ok_and(|m| m.len() > 0),
            None => self.vm_exit_code(id) == Some(0),
        }
    }

    fn boot_failure(&self, id: &str) -> Option<String> {
        let ran = lock(&self.sandboxes).get(id)?.ran_sign.clone()?;
        runtime_config::boot_failure(&ran)
    }

    fn save_work(&self, id: &str, kill: bool, cancel: &dyn Fn() -> bool) {
        let (ws, sock) = {
            let map = lock(&self.sandboxes);
            let Some(sb) = map.get(id) else { return };
            let running = sb
                .vm
                .as_ref()
                .is_some_and(|vm| matches!(lock(vm).try_wait(), Ok(None)));
            match (&sb.workspace, &sb.config.vsock_socket, running) {
                (Some(ws), Some(sock), true) => (ws.clone(), sock.clone()),
                _ => return,
            }
        };
        self.save_workspace(id, &ws, &sock, kill, cancel);
    }

    fn workload_ended(&self, id: &str) -> Option<(i32, std::time::SystemTime)> {
        use std::io::Read;
        let sign = lock(&self.sandboxes).get(id)?.ran_sign.clone()?;
        let (dir, name) = (sign.parent()?, sign.file_name()?);
        let mut ended = name.to_os_string();
        ended.push(runtime_config::WORKLOAD_ENDED_SUFFIX);
        // The guest's file: by handle, no link, a few bytes.
        let file = nanosb_platform::beneath::Dir::open(dir)
            .ok()?
            .file(&ended)
            .ok()?;
        let when = file.metadata().ok()?.modified().ok()?;
        let mut text = String::new();
        file.take(16).read_to_string(&mut text).ok()?;
        Some((text.trim().parse().ok()?, when))
    }

    fn signal_workload(&self, id: &str, signal: super::HoldSignal) {
        let Some(sign) = lock(&self.sandboxes)
            .get(id)
            .and_then(|sb| sb.ran_sign.clone())
        else {
            return;
        };
        let (Some(dir), Some(name)) = (sign.parent(), sign.file_name()) else {
            return;
        };
        let mut file = name.to_os_string();
        file.push(match signal {
            super::HoldSignal::Saving => runtime_config::WORKLOAD_SAVING_SUFFIX,
            super::HoldSignal::Release => runtime_config::WORKLOAD_RELEASE_SUFFIX,
        });
        // A new word each time: the guest judges by its own clock when it
        // changed, never by the file's time.
        static WORDS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let word = WORDS
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst)
            .to_string();
        // Anew, never through what the guest left there.
        let made = nanosb_platform::beneath::Dir::open(dir).and_then(|d| {
            match d.remove(&file) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e),
                _ => {}
            }
            d.create(&file, word.as_bytes())
        });
        if let Err(e) = made {
            warn!("telling the guest that holds its VM ({signal:?}): {e}");
        }
    }

    fn save_moved(&self, id: &str) -> Option<u64> {
        let ws = lock(&self.sandboxes).get(id)?.saving.clone()?;
        Some(ws.moved())
    }

    fn work_state(&self, id: &str) -> Option<super::WorkState> {
        // None where no save ran this run (one that never came up, or a VM
        // that ended by itself): the supervisor knows which.
        lock(&self.sandboxes).get(id)?.work.clone()
    }

    fn boot_output(&self, id: &str) -> Option<super::BootOutput> {
        let map = lock(&self.sandboxes);
        let sb = map.get(id)?;
        Some(super::BootOutput {
            end_mark: sb.boot_end.clone()?,
            ran_sign: sb.ran_sign.clone()?,
            kernel_log: Some(vm_log(&sb.bundle)),
            kernel_log_from: sb.vm_log_from,
        })
    }

    fn boot_notices(&self, id: &str) -> Vec<String> {
        lock(&self.sandboxes)
            .get(id)
            .map(|sb| {
                let mut all = sb.boot_notices.clone();
                let note = sb.workspace.as_ref().and_then(|ws| ws.note());
                // Without what the start said already.
                let note = note.map(|note| {
                    let new = all.iter().fold(note, |note, told| note.replace(told, ""));
                    new.trim().to_string()
                });
                all.extend(note.filter(|note| !note.is_empty()));
                all
            })
            .unwrap_or_default()
    }

    fn vm_exit_code(&self, id: &str) -> Option<i32> {
        let mut map = lock(&self.sandboxes);
        map.get_mut(id).and_then(Self::refresh)
    }

    async fn stop(&self, id: &str) -> Result<()> {
        // Blocks for the guest sync and the grace period, as the libkrun
        // driver's stop does; callers run it on a blocking context.
        self.stop_impl(id)?;
        // Not after a failure: the VM may still have the disks.
        if let Some(sb) = lock(&self.sandboxes).get_mut(id) {
            sb.disk_locks.clear();
        }
        Ok(())
    }

    async fn destroy(&self, id: &str) -> Result<()> {
        let sb = lock(&self.sandboxes).remove(id);
        if let Some(mut sb) = sb {
            sb.ws_stop.store(true, Ordering::SeqCst);
            if let Some(vm) = sb.vm.take() {
                let _ = lock(&vm).kill();
            }
            drop(sb.network.take());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `NANOSB_DEPS_DIR` wins, then the runtime folder's `bin\` (the
    /// desktop app's version folder), then the executable's own folder.
    #[test]
    fn the_support_folder_follows_the_runtime_folder() {
        let exe = Path::new(r"C:\Program Files\nanosb\bin\nanosb.exe");
        let rt = Path::new(r"C:\h\desktop\runtime\0.4.0");
        assert_eq!(
            deps_dir_in(None, None, exe),
            PathBuf::from(r"C:\Program Files\nanosb\bin")
        );
        assert_eq!(deps_dir_in(None, Some(rt), exe), rt.join("bin"));
        assert_eq!(
            deps_dir_in(Some(std::ffi::OsStr::new(r"C:\deps")), Some(rt), exe),
            PathBuf::from(r"C:\deps")
        );
        assert_eq!(
            deps_dir_in(Some(std::ffi::OsStr::new("")), Some(rt), exe),
            rt.join("bin")
        );
    }

    /// A start during a swap waits for it and then reads the new set.
    #[test]
    fn a_start_during_a_swap_waits_and_reads_the_new_set() {
        let dir = tempfile::tempdir().unwrap();
        let deps = dir.path().join("bin é");
        std::fs::create_dir_all(&deps).unwrap();
        std::fs::write(deps.join("krun.dll"), "old").unwrap();
        let lock = deps.join(nanosb_protocol::RUNTIME_SWAP_LOCK_FILE);
        let swap = nanosb_platform::sys::lock_exclusive(&lock).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let d2 = deps.clone();
        let start = std::thread::spawn(move || {
            let _g = support_files_guard(&d2).expect("lock");
            tx.send(std::fs::read_to_string(d2.join("krun.dll")).unwrap())
                .unwrap();
        });
        assert!(
            rx.recv_timeout(std::time::Duration::from_millis(300))
                .is_err(),
            "waits while the swap holds the lock"
        );
        std::fs::rename(deps.join("krun.dll"), deps.join("krun.dll.prev")).unwrap();
        std::fs::write(deps.join("krun.dll"), "new").unwrap();
        drop(swap);
        assert_eq!(
            rx.recv_timeout(std::time::Duration::from_secs(10)).unwrap(),
            "new"
        );
        start.join().unwrap();
    }

    /// The supervisor-wide hold and the start's own guard are both shared:
    /// a start inside a held supervisor never waits on itself, and a swap
    /// waits while either is held.
    #[test]
    fn a_held_supervisor_lock_blocks_a_swap_but_not_its_own_start() {
        let dir = tempfile::tempdir().unwrap();
        let deps = dir.path().join("bin");
        std::fs::create_dir_all(&deps).unwrap();
        let held = support_files_guard(&deps).expect("supervisor hold");
        let own_start = support_files_guard(&deps).expect("start inside the hold");
        drop(own_start);
        let lock = deps.join(nanosb_protocol::RUNTIME_SWAP_LOCK_FILE);
        assert!(
            nanosb_platform::sys::try_lock_exclusive(&lock)
                .unwrap()
                .is_none(),
            "a swap can't start while the supervisor holds the lock"
        );
        drop(held);
        assert!(
            nanosb_platform::sys::try_lock_exclusive(&lock)
                .unwrap()
                .is_some(),
            "the swap proceeds once the supervisor's start is done"
        );
    }

    fn cfg() -> SandboxConfig {
        SandboxConfig::builder().name("t").image("alpine").build()
    }

    #[test]
    fn plan_runs_the_command_and_serves_when_exec_is_on() {
        let mut c = cfg();
        c.command = Some("echo".into());
        c.command_args = vec!["hi".into()];
        c.vsock_socket = Some(r"C:\x\exec.sock".into());
        c.vsock_port = Some(1024);
        let p = boot_plan(&c, Some("/agent/exec-agent"));
        assert_eq!(p.port, Some(1024));
        assert_eq!(p.workload, vec!["echo", "hi"]);
        assert_eq!(
            guest_command(&p, "/home/developer"),
            vec![
                GUEST_AGENT,
                "boot",
                "--lower",
                "/dev/vdb",
                "--rw",
                "/dev/vdc",
                "--workdir",
                "/home/developer",
                "--port",
                "1024",
                "--",
                "echo",
                "hi"
            ]
        );
    }

    #[test]
    fn agent_as_command_means_serve_only() {
        let mut c = cfg();
        c.command = Some("/agent/exec-agent".into());
        c.command_args = vec!["1024".into()];
        c.vsock_socket = Some("s".into());
        c.vsock_port = Some(1024);
        let p = boot_plan(&c, Some("/agent/exec-agent"));
        assert_eq!(
            p,
            BootPlan {
                port: Some(1024),
                workload: vec![],
                user: None,
                home: None,
            }
        );
        assert!(!guest_command(&p, "/").contains(&"--".to_string()));
    }

    #[test]
    fn docker_checks_follow_the_libkrun_driver() {
        use crate::config::{DockerConfig, DockerNetwork};
        let mut c = cfg();
        assert!(check_docker(&c, false).is_ok());
        c.docker = Some(DockerConfig::default());
        assert!(
            check_docker(&c, false).is_ok(),
            "docker present but disabled"
        );
        c.docker = Some(DockerConfig {
            enabled: true,
            ..Default::default()
        });
        // Host networking (the default) needs neither a NIC nor netfilter.
        c.network.enabled = false;
        assert!(check_docker(&c, false).is_ok());
        // Bridge: the guest NIC and the netfilter firmware.
        c.docker.as_mut().unwrap().network = DockerNetwork::Bridge;
        let e = check_docker(&c, true).unwrap_err().to_string();
        assert!(e.contains("network.enabled=true"), "{e}");
        c.network.enabled = true;
        let e = check_docker(&c, false).unwrap_err().to_string();
        assert!(e.contains(crate::firmware::NETFILTER_MARKER), "{e}");
        assert!(check_docker(&c, true).is_ok());
        // The shared Tier-1 policy applies.
        c.docker.as_mut().unwrap().data_size_bytes = 0;
        assert!(check_docker(&c, true).is_err());
    }

    #[test]
    fn docker_env_matches_the_libkrun_driver() {
        use crate::config::{DockerConfig, DockerRegistryAuth};
        let mut c = cfg();
        assert!(docker_env(&c).is_empty());
        c.docker = Some(DockerConfig::default());
        let env = docker_env(&c);
        assert!(env.contains_key("NANOSB_DOCKER"));
        assert!(!env.contains_key("DOCKER_HOST"), "disabled: no DOCKER_HOST");
        let mut d = DockerConfig {
            enabled: true,
            ..Default::default()
        };
        d.registry_auths.push(DockerRegistryAuth {
            host: "r.example".into(),
            username: "u".into(),
            password: "s3cr3t".into(),
        });
        c.docker = Some(d);
        let env = docker_env(&c);
        assert_eq!(env["DOCKER_HOST"], "unix:///var/run/docker.sock");
        // Credentials ride the secrets env, never NANOSB_DOCKER.
        assert!(!env["NANOSB_DOCKER"].contains("s3cr3t"));
        assert!(env[crate::config::DOCKER_AUTH_ENV].contains("s3cr3t"));
        assert_eq!(env["DOCKER_CONFIG"], crate::config::DOCKER_CONFIG_DIR);
    }

    #[test]
    fn a_workload_user_reaches_the_boot_command() {
        let mut c = cfg();
        c.user = Some("developer".into());
        c.home = Some("/home/developer".into());
        c.command = Some("claude".into());
        let p = boot_plan(&c, None);
        let cmd = guest_command(&p, "/home/developer");
        let at = cmd.iter().position(|a| a == "--user").unwrap();
        assert_eq!(cmd[at + 1], "developer");
        assert_eq!(cmd[at + 2], "--home");
        assert_eq!(cmd[at + 3], "/home/developer");
        assert!(at < cmd.iter().position(|a| a == "--").unwrap());
        for root in ["0", "root", "0:0", ""] {
            c.user = Some(root.into());
            let cmd = guest_command(&boot_plan(&c, None), "/");
            assert!(!cmd.contains(&"--user".to_string()), "{root}");
        }
    }

    #[test]
    fn no_command_and_no_exec_holds_the_vm() {
        let p = boot_plan(&cfg(), None);
        assert_eq!(p.port, None);
        assert_eq!(p.workload, vec!["/bin/sleep", "infinity"]);
    }

    #[test]
    fn env_has_defaults_and_startup_config() {
        let mut c = cfg();
        c.env.insert("PATH".into(), "/custom".into());
        c.hostname = Some("box".into());
        let e = guest_env(&c);
        assert_eq!(e["PATH"], "/custom");
        // As on macOS and Linux, also without a terminal; the user's own counts.
        assert_eq!(e["TERM"], "xterm-256color");
        c.env.insert("TERM".into(), "dumb".into());
        assert_eq!(guest_env(&c)["TERM"], "dumb");
        assert_eq!(e["NANOSB_HOSTNAME"], "box");
        assert!(!e.contains_key("CLAUDE_CONFIG_DIR"));
        let mut home = Mount::bind("/disk", "/home/me");
        home.keep_out = vec![".claude".into()];
        c.mounts.push(home);
        assert_eq!(guest_env(&c)["CLAUDE_CONFIG_DIR"], "/home/me/.claude");
        c.env.insert("CLAUDE_CONFIG_DIR".into(), "/mine".into());
        assert_eq!(guest_env(&c)["CLAUDE_CONFIG_DIR"], "/mine");
        assert_eq!(e["NANOSB_RLIMITS"], "[]");
        assert!(!e.contains_key("NANOSB_PIDS_MAX"), "no limit unless asked");
        c.max_pids = 64;
        assert_eq!(guest_env(&c)["NANOSB_PIDS_MAX"], "64");
    }

    /// The user's own settings for git by environment, and ours beside them. What the
    /// folder's git says of line ends is the repository's own here, not this machine's.
    #[test]
    fn the_boot_has_both_the_users_git_settings_and_ours() {
        let mut c = cfg();
        let name = "GIT_CONFIG_PARAMETERS";
        c.env.insert(name.into(), "'user.name=me'".into());
        assert_eq!(boot_env(&c, None)[name], "'user.name=me'");
        let ends = "'core.autocrlf=input' 'core.safecrlf=false' ";
        for (crlf, ours) in [("false", ""), ("true", ends)] {
            let tmp = tempfile::tempdir().unwrap();
            for args in [&["init", "-q"][..], &["config", "core.autocrlf", crlf]] {
                let mut git = std::process::Command::new("git");
                assert!(git
                    .arg("-C")
                    .arg(tmp.path())
                    .args(args)
                    .status()
                    .unwrap()
                    .success());
            }
            let env = boot_env(&c, Some(tmp.path()));
            assert_eq!(
                env[name],
                format!("'gc.auto=0' 'maintenance.auto=false' {ours}'user.name=me'"),
                "core.autocrlf={crlf}"
            );
        }
    }

    #[test]
    fn each_start_has_its_own_sign() {
        let first = ran_file();
        std::thread::sleep(Duration::from_millis(20));
        assert_ne!(first, ran_file());
        assert!(first.starts_with(RAN_FILE));
    }

    #[test]
    fn mounts_become_shares_disks_and_a_guest_plan() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("data dir");
        std::fs::create_dir_all(&dir).unwrap();
        let file = tmp.path().join("conf.txt");
        std::fs::write(&file, "x").unwrap();
        let img = tmp.path().join("vol.raw");
        std::fs::write(&img, "").unwrap();
        let mut ro = Mount::bind(dir.clone(), "/data");
        ro.readonly = true;
        let mut f = Mount::bind(file.clone(), "/etc/app.conf");
        f.file = true;
        f.gid = Some(20);
        let mut d = Mount::virtiofs(img.clone(), "/vol");
        d.disk_image = Some("raw".into());
        d.fstype = Some("ext4".into());
        let mounts = vec![ro, f, Mount::tmpfs("/scratch"), d];
        let extra = vec![
            ExtraMount {
                tag: "agent".into(),
                host_path: tmp.path().display().to_string(),
                target: "/agent".into(),
                readonly: false,
                give: false,
            },
            ExtraMount {
                tag: "workspace".into(),
                host_path: dir.display().to_string(),
                target: "/workspace".into(),
                readonly: false,
                give: false,
            },
        ];
        let l = mount_layout(&mounts, &extra).unwrap();
        let tags: Vec<&str> = l.shares.iter().map(|s| s.tag.as_str()).collect();
        assert_eq!(tags, ["mount0", "mount1", "workspace"]);
        assert!(!l.shares[0].host_path.to_string_lossy().starts_with(r"\\?\"));
        // None of them is nanosandbox's: left as they are.
        assert!(l.shares.iter().all(|s| !s.case_sensitive));
        assert_eq!(l.shares[1].host_path, host_path(tmp.path()).unwrap());
        assert_eq!(l.disks.len(), 1);
        assert_eq!(l.disks[0].format, DiskFormat::Raw);
        let p = &l.plans;
        assert_eq!(p[0]["kind"], "virtiofs");
        assert_eq!(p[0]["tag"], "mount0");
        assert_eq!(p[0]["target"], "/data");
        assert_eq!(p[0]["readonly"], true);
        for e in p.iter() {
            let share = e["kind"] == "virtiofs" || e["kind"] == "file";
            assert_eq!(e["give"], share, "{e}");
        }
        // The root of a writable share, also the one a single file is staged
        // in: not the read-only one, the file itself, the tmpfs or the disk.
        let roots: Vec<_> = p.iter().map(|e| e["give_root"] == true).collect();
        assert_eq!(roots, [false, true, false, false, false, true]);
        assert_eq!(p[1]["kind"], "virtiofs");
        assert_eq!(p[1]["target"], "/.nanosb/mnt/mount1");
        // With the file's own owner.
        assert_eq!((&p[1]["gid"], &p[2]["gid"]), (&20.into(), &20.into()));
        assert!(p[1].get("uid").is_none());
        assert_eq!(p[2]["kind"], "file");
        assert_eq!(p[2]["source"], "/.nanosb/mnt/mount1/conf.txt");
        assert_eq!(p[2]["target"], "/etc/app.conf");
        assert_eq!(p[3]["kind"], "tmpfs");
        assert_eq!(p[4]["kind"], "disk");
        assert_eq!(p[4]["source"], "/dev/vdd");
        // The disk's serial: the guest finds the Docker data disk by it.
        assert_eq!(p[4]["tag"], "vdd");
        assert_eq!(p[4]["fstype"], "ext4");
        assert_eq!(p[5]["tag"], "workspace");
        assert_eq!(p.len(), 6);
        let hot = plan(HOT_GUEST_DIR, "virtiofs", Some(HOT_TAG), None, None, false);
        assert_eq!(hot["give_root"], false);
        let beside = plan("/.nanosb/mnt2", "virtiofs", None, None, None, false);
        assert_eq!(beside["give_root"], false);
    }

    #[test]
    fn a_missing_mount_source_or_relative_target_is_an_error() {
        let tmp = tempfile::tempdir().unwrap();
        let m = Mount::bind(tmp.path().join("nope"), "/x");
        assert!(mount_layout(&[m], &[]).is_err());
        let m = Mount::bind(tmp.path().to_path_buf(), "x");
        assert!(mount_layout(&[m], &[]).is_err());
        let mut m = Mount::virtiofs(tmp.path().to_path_buf(), "/x");
        m.disk_image = Some("vhdx".into());
        assert!(mount_layout(&[m], &[]).is_err());
        let img = tmp.path().join("d.vmdk");
        std::fs::write(&img, "").unwrap();
        let mut m = Mount::virtiofs(img, "/x");
        m.disk_image = Some("vmdk".into());
        assert!(mount_layout(std::slice::from_ref(&m), &[]).is_err());
        m.readonly = true;
        assert!(mount_layout(&[m], &[]).is_ok());
    }

    #[test]
    fn a_root_of_the_users_is_attached_as_it_is_or_refused() {
        let mut c = cfg();
        let base = Path::new(r"C:\x\root.img");
        let mut root = |fstype: Option<&str>, format: Option<&str>, overlay| {
            c.rootfs = Some(crate::config::RootfsConfig {
                source: RootfsSource::DiskImage,
                path: Some(base.to_string_lossy().into_owned()),
                fstype: fstype.map(str::to_string),
                format: format.map(str::to_string),
                read_only: true,
                overlay,
            });
            let images = user_images(&c).len();
            root_disk(&c, base)
                .map(|d| (d.format, d.read_only, images))
                .map_err(|e| e.to_string())
        };
        assert_eq!(root(None, None, false), Ok((DiskFormat::Raw, true, 1)));
        let qcow2 = root(Some("ext4"), Some("qcow2"), false);
        assert_eq!(qcow2, Ok((DiskFormat::Qcow2, true, 1)));
        // The image's own base is no image of the user's.
        assert_eq!(root(Some("ext4"), Some("raw"), true).unwrap().2, 0);
        assert!(root(None, Some("vhd"), false).is_err());
    }

    #[test]
    fn dns_zones_need_ipv4_addresses() {
        let mut c = cfg();
        c.network
            .dns_zones
            .insert("db.internal".into(), "10.0.0.7".into());
        let z = dns_zones(&c).unwrap();
        assert_eq!(z[0].name, "db.internal.");
        c.network.dns_zones.insert("bad".into(), "nope".into());
        assert!(dns_zones(&c).is_err());
    }

    #[test]
    fn workspace_mounts_follow_the_mode() {
        let tmp = tempfile::tempdir().unwrap();
        let mut c = cfg();
        c.project = Some(crate::config::ProjectConfig {
            path: tmp.path().to_path_buf(),
            branch: None,
            mount_point: "/home/developer".into(),
            auto_sync: false,
        });
        let em = |tag: &str, target: &str| ExtraMount {
            tag: tag.into(),
            host_path: tmp.path().to_string_lossy().into_owned(),
            target: target.into(),
            readonly: false,
            give: false,
        };
        let planned = vec![
            em("agent", "/agent"),
            em("nanosb-0", "/home/developer/"),
            em("nanosb-1", "/home/developer/.claude"),
        ];
        // Shared: the host layer's share stays; none is added.
        let shared = workspace_mounts(&c, None, planned.clone());
        assert_eq!(shared.len(), 3);
        // Shared without a planned share: the project dir is shared first.
        let direct = workspace_mounts(&c, None, vec![em("agent", "/agent")]);
        assert_eq!(direct[0].tag, "workspace");
        assert_eq!(direct[0].target, "/home/developer");
        // Isolated: the project share is replaced by the exchange share.
        let ws = Workspace::new(c.project.as_ref().unwrap(), "id", &tmp.path().join("b")).unwrap();
        let iso = workspace_mounts(&c, Some(&ws), planned);
        let tags: Vec<&str> = iso.iter().map(|m| m.tag.as_str()).collect();
        assert_eq!(tags, ["agent", "nanosb-1", WS_TAG]);
        assert_eq!(iso[2].target, WS_GUEST_DIR);
    }

    #[test]
    fn root_users() {
        assert!(crate::runtime::disk_boot::user_is_root("0"));
        assert!(crate::runtime::disk_boot::user_is_root("root"));
        assert!(crate::runtime::disk_boot::user_is_root(" "));
        assert!(!crate::runtime::disk_boot::user_is_root("developer"));
        assert!(!crate::runtime::disk_boot::user_is_root("1000:1000"));
    }

    #[test]
    fn agent_comes_from_the_staged_mount_first() {
        let m = ExtraMount {
            tag: "agent".into(),
            host_path: r"C:\s\agent".into(),
            target: "/agent".into(),
            readonly: false,
            give: false,
        };
        assert_eq!(
            WhpRuntime::agent_host_path(
                Path::new(r"C:\h\bundles\x"),
                &[m],
                Some(PathBuf::from(r"C:\g")),
                &[]
            ),
            Path::new(r"C:\s\agent").join(AGENT_FILE)
        );
    }

    #[test]
    fn agent_falls_back_to_guest_bin_then_the_install_dir() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home dir");
        let bundle = home.join("bundles").join("x");
        let bin = tmp.path().join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        // Nothing staged anywhere: the guest-bin path (for the error).
        assert_eq!(
            WhpRuntime::agent_host_path(&bundle, &[], None, &[&bin]),
            home.join("guest-bin").join(AGENT_FILE)
        );
        // Installed next to the executable.
        std::fs::write(bin.join(AGENT_FILE), b"x").unwrap();
        assert_eq!(
            WhpRuntime::agent_host_path(&bundle, &[], None, &[&bin]),
            bin.join(AGENT_FILE)
        );
        // A guest-bin copy wins over the install dir.
        std::fs::create_dir_all(home.join("guest-bin")).unwrap();
        std::fs::write(home.join("guest-bin").join(AGENT_FILE), b"x").unwrap();
        assert_eq!(
            WhpRuntime::agent_host_path(&bundle, &[], None, &[&bin]),
            home.join("guest-bin").join(AGENT_FILE)
        );
        // The env override wins over both.
        assert_eq!(
            WhpRuntime::agent_host_path(&bundle, &[], Some(PathBuf::from(r"C:\g")), &[&bin]),
            Path::new(r"C:\g").join(AGENT_FILE)
        );
    }
}
