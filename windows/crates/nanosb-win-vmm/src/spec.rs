//! What to boot: [`VmSpec`] and its validation.
//!
//! The spec is plain data (serde), written by the owner to a file in the run
//! directory and read by the boot subprocess (`nanosb-vm.exe --spec <file>`).
//! Validation runs in both: in the owner so errors come back from
//! [`VmHandle::spawn`](crate::VmHandle) before a process exists, and in the
//! boot subprocess because it is the one that uses the paths.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::VmError;
use crate::limits::Limits;

/// File names the boot subprocess needs in the dependency directory.
pub const KRUN_DLL: &str = "krun.dll";
/// The guest kernel, loaded by krun.dll by basename.
pub const KRUNFW_DLL: &str = "libkrunfw.dll";
/// The patched guest init built by `windows/deps/build-libkrun.ps1` (patches 0004:
/// exit code with a block root, 0005: console reopened so ttyname() works, and
/// 0026: the console is waited for). Required: the init embedded by krun-init-blob would report exit
/// code 0 for every guest.
pub const KRUN_INIT: &str = "krun-init";

/// Longest AF_UNIX path Windows accepts (`sun_path` is 108 bytes with NUL).
pub const MAX_UNIX_PATH: usize = 107;

/// Default MAC of the guest NIC: gvproxy's static lease gives it 192.168.127.2.
pub const DEFAULT_MAC: [u8; 6] = [0x5a, 0x94, 0xef, 0xe4, 0x0c, 0xee];

/// Image format of a [`Disk`] (what libkrun's virtio-blk can open).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiskFormat {
    #[default]
    Raw,
    Qcow2,
    Vmdk,
}

impl std::str::FromStr for DiskFormat {
    type Err = VmError;

    fn from_str(s: &str) -> Result<Self, VmError> {
        match s.to_ascii_lowercase().as_str() {
            "raw" | "img" => Ok(Self::Raw),
            "qcow2" => Ok(Self::Qcow2),
            "vmdk" => Ok(Self::Vmdk),
            other => Err(VmError::InvalidSpec(format!(
                "unknown disk format {other:?}"
            ))),
        }
    }
}

/// A disk image attached through virtio-blk.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Disk {
    /// Image file, e.g. a raw (sparse) ext4 image built by nanosandbox (`nanosb-ext4`).
    pub path: PathBuf,
    /// Attach read-only. A read-only ext4 root is mounted `ro,noload`.
    #[serde(default)]
    pub read_only: bool,
    /// Image format (default raw).
    #[serde(default)]
    pub format: DiskFormat,
}

impl Disk {
    /// A raw image, read-write or read-only.
    pub fn raw(path: impl Into<PathBuf>, read_only: bool) -> Self {
        Self {
            path: path.into(),
            read_only,
            format: DiskFormat::Raw,
        }
    }
}

/// A host directory shared with the guest through virtio-fs.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Share {
    /// Mount tag (`mount -t virtiofs <tag> <dir>` in the guest).
    pub tag: String,
    /// Host directory. The guest mounts it itself (krun-init only mounts
    /// the root).
    pub host_path: PathBuf,
    /// Serve the share read-only (libkrun answers every change with EROFS).
    /// A read-only share needs only read access to the host directory and
    /// is left as it is.
    #[serde(default)]
    pub read_only: bool,
    /// Make every directory of the tree case-sensitive before boot and leave it
    /// so (WIN-71): two names that differ only in case are two files, as on
    /// Linux. Only for a directory that belongs to nanosandbox: programs on
    /// Windows that spell a name in other case no longer find it, and the first
    /// time may need every entry to be movable. Without it (the default) the
    /// directory is left as it is, and the guest sees names as Windows does, as
    /// a guest on macOS does on its case-insensitive disk. No effect on a
    /// read-only share.
    #[serde(default)]
    pub case_sensitive: bool,
}

impl Share {
    /// A writable share of a directory that is left as it is.
    pub fn new(tag: impl Into<String>, host_path: impl Into<PathBuf>) -> Self {
        Self {
            tag: tag.into(),
            host_path: host_path.into(),
            read_only: false,
            case_sensitive: false,
        }
    }

    /// The share, its tree made case-sensitive ([`Share::case_sensitive`]).
    pub fn made_case_sensitive(self) -> Self {
        Self {
            case_sensitive: true,
            ..self
        }
    }

    /// A read-only share.
    pub fn read_only(tag: impl Into<String>, host_path: impl Into<PathBuf>) -> Self {
        Self {
            read_only: true,
            ..Self::new(tag, host_path)
        }
    }
}

/// How the guest console reaches the boot subprocess's stdio handles.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum ConsoleMode {
    /// stdin, stdout and stderr stay separate streams (virtio-console ports
    /// `krun-stdin`/`krun-stdout`/`krun-stderr`). Closing stdin gives the
    /// workload EOF.
    #[default]
    Pipes,
    /// The workload runs on a terminal (`/dev/hvc0`, its controlling tty)
    /// of the given fixed size; stdout and stderr are merged on stdout.
    Tty { cols: u16, rows: u16 },
}

/// A guest vsock port served to host clients as a local endpoint.
///
/// The endpoint is the same kind `nanosb-platform`'s `LocalListener` creates
/// on Windows: a named pipe `\\.\pipe\nanosb-<hash of the path>` (see
/// [`endpoint_name`](crate::endpoint_name)), restricted to the current user,
/// plus an empty marker file at `endpoint`. `LocalStream::connect(endpoint)`
/// reaches the guest port through it. Each connection is a new guest vsock
/// connection; it ends at once if nothing in the guest listens yet.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct VsockBridge {
    pub guest_port: u32,
    pub endpoint: PathBuf,
}

/// virtio-net linked to a running gvproxy (`-listen-qemu unix://...`).
/// gvproxy's lifecycle belongs to `nanosb-win-net`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NetLink {
    /// gvproxy's QEMU-protocol AF_UNIX socket (≤ 107 bytes).
    pub socket: PathBuf,
    #[serde(default = "default_mac")]
    pub mac: [u8; 6],
}

fn default_mac() -> [u8; 6] {
    DEFAULT_MAC
}

/// libkrun log level, written to `<run_dir>\vm.log`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LogLevel {
    Off,
    Error,
    #[default]
    Warn,
    Info,
    Debug,
    Trace,
}

/// Everything needed to boot one VM.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct VmSpec {
    pub cpus: u8,
    pub memory_mib: u32,
    /// Root filesystem (`/dev/vda`, ext4); init remounts it as `/`.
    pub root_disk: Disk,
    /// Further disks: `/dev/vdb`, `/dev/vdc`, ...
    #[serde(default)]
    pub disks: Vec<Disk>,
    #[serde(default)]
    pub shares: Vec<Share>,
    #[serde(default)]
    pub console: ConsoleMode,
    #[serde(default)]
    pub vsock: Vec<VsockBridge>,
    #[serde(default)]
    pub net: Option<NetLink>,
    /// Workload argv (absolute path or looked up in `PATH`).
    pub command: Vec<String>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    #[serde(default)]
    pub workdir: Option<String>,
    /// `RESOURCE_ID=cur:max` entries for init (e.g. `7=1024:1024`).
    #[serde(default)]
    pub rlimits: Vec<String>,
    /// Private per-VM directory: spec, log, AF_UNIX sockets, control pipe.
    pub run_dir: PathBuf,
    /// Directory with krun.dll, libkrunfw.dll and krun-init. `None`: the
    /// directory of `nanosb-vm.exe`.
    #[serde(default)]
    pub deps_dir: Option<PathBuf>,
    #[serde(default)]
    pub log_level: LogLevel,
}

impl VmSpec {
    /// A spec with defaults: 2 vCPUs, 1024 MiB, pipes console, no devices
    /// beyond the root disk.
    pub fn new(
        root_disk: impl Into<PathBuf>,
        command: Vec<String>,
        run_dir: impl Into<PathBuf>,
    ) -> Self {
        Self {
            cpus: 2,
            memory_mib: 1024,
            root_disk: Disk::raw(root_disk, false),
            disks: Vec::new(),
            shares: Vec::new(),
            console: ConsoleMode::Pipes,
            vsock: Vec::new(),
            net: None,
            command,
            env: BTreeMap::new(),
            workdir: None,
            rlimits: Vec::new(),
            run_dir: run_dir.into(),
            deps_dir: None,
            log_level: LogLevel::Warn,
        }
    }

    /// Checks everything that does not need the hypervisor: limits, paths,
    /// dependency files, port numbers, names. `deps_dir` is the directory
    /// that will be searched (the spec's, or the boot executable's).
    pub fn validate(&self, limits: &Limits, deps_dir: &Path) -> Result<(), VmError> {
        limits.check(self.cpus, self.memory_mib)?;
        if self.command.is_empty() || self.command[0].is_empty() {
            return Err(VmError::InvalidSpec("command is empty".into()));
        }
        for (k, v) in &self.env {
            if k.is_empty() || k.contains('=') || k.contains('\0') || v.contains('\0') {
                return Err(VmError::InvalidSpec(format!(
                    "invalid environment variable {k:?}"
                )));
            }
        }
        if self.command.iter().any(|a| a.contains('\0')) {
            return Err(VmError::InvalidSpec("command contains a NUL byte".into()));
        }
        if let ConsoleMode::Tty { cols, rows } = self.console {
            if cols == 0 || rows == 0 {
                return Err(VmError::InvalidSpec(format!("terminal size {cols}x{rows}")));
            }
        }
        for d in std::iter::once(&self.root_disk).chain(&self.disks) {
            if !d.path.is_file() {
                return Err(VmError::NotFound {
                    what: "disk image",
                    path: d.path.clone(),
                });
            }
        }
        // vda..vdz: the root plus 25 more.
        if self.disks.len() > 25 {
            return Err(VmError::InvalidSpec(format!(
                "{} data disks (at most 25)",
                self.disks.len()
            )));
        }
        let mut tags = Vec::new();
        for s in &self.shares {
            if s.tag.is_empty() || s.tag.len() > 36 || s.tag.contains('\0') {
                return Err(VmError::InvalidSpec(format!(
                    "share tag {:?} (1..36 bytes)",
                    s.tag
                )));
            }
            if s.tag == ROOT_TAG || tags.contains(&&s.tag) {
                return Err(VmError::InvalidSpec(format!(
                    "duplicate share tag {:?}",
                    s.tag
                )));
            }
            tags.push(&s.tag);
            if !s.host_path.is_dir() {
                return Err(VmError::NotFound {
                    what: "share directory",
                    path: s.host_path.clone(),
                });
            }
        }
        let mut ports = Vec::new();
        for b in &self.vsock {
            if b.guest_port == 0
                || RESERVED_VSOCK_PORTS.contains(&b.guest_port)
                || ports.contains(&b.guest_port)
            {
                return Err(VmError::InvalidSpec(format!(
                    "vsock port {} is reserved or duplicated",
                    b.guest_port
                )));
            }
            ports.push(b.guest_port);
            if b.endpoint.as_os_str().is_empty() {
                return Err(VmError::InvalidSpec("empty vsock endpoint path".into()));
            }
        }
        if let Some(net) = &self.net {
            check_unix_path(&net.socket)?;
        }
        if self.run_dir.as_os_str().is_empty() {
            return Err(VmError::InvalidSpec("empty run_dir".into()));
        }
        for name in [KRUN_DLL, KRUNFW_DLL, KRUN_INIT] {
            let path = deps_dir.join(name);
            if !path.is_file() {
                return Err(VmError::MissingDependency { name, path });
            }
        }
        Ok(())
    }

    /// Path of the AF_UNIX socket libkrun listens on for `guest_port`:
    /// in the run dir, or in the temp dir when that path would be too long
    /// for AF_UNIX (the name then carries a hash of the run dir).
    pub fn unix_socket_path(&self, guest_port: u32) -> PathBuf {
        let p = self.run_dir.join(format!("v{guest_port}.sock"));
        if p.as_os_str().len() <= MAX_UNIX_PATH {
            return p;
        }
        let tag = short_hash(&self.run_dir.to_string_lossy());
        std::env::temp_dir().join(format!("nanosb-{tag}-v{guest_port}.sock"))
    }
}

/// Tag of the NullFs root that carries init (fixed by libkrun).
pub(crate) const ROOT_TAG: &str = "/dev/root";

/// Guest vsock ports used by libkrun or krun-init itself (123: timesync).
pub const RESERVED_VSOCK_PORTS: &[u32] = &[123];

pub(crate) fn check_unix_path(p: &Path) -> Result<(), VmError> {
    if p.as_os_str().len() > MAX_UNIX_PATH {
        return Err(VmError::PathTooLong {
            path: p.to_path_buf(),
            max: MAX_UNIX_PATH,
        });
    }
    Ok(())
}

/// First 16 hex chars of SHA-256 over `s`.
pub(crate) fn short_hash(s: &str) -> String {
    use sha2::{Digest, Sha256};
    let d = Sha256::digest(s.as_bytes());
    d[..8].iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn deps(dir: &Path) {
        for f in [KRUN_DLL, KRUNFW_DLL, KRUN_INIT] {
            std::fs::write(dir.join(f), b"x").unwrap();
        }
    }

    fn spec(dir: &Path) -> VmSpec {
        let root = dir.join("root.ext4");
        std::fs::write(&root, b"").unwrap();
        VmSpec::new(root, vec!["/bin/true".into()], dir.join("run"))
    }

    const LIMITS: Limits = Limits {
        max_cpus: 16,
        max_memory_mib: 8192,
    };

    #[test]
    fn valid_spec_passes_and_round_trips() {
        let d = tempfile::tempdir().unwrap();
        deps(d.path());
        let s = spec(d.path());
        s.validate(&LIMITS, d.path()).unwrap();
        let back: VmSpec = serde_json::from_str(&serde_json::to_string(&s).unwrap()).unwrap();
        assert_eq!(back, s);
    }

    #[test]
    fn missing_krun_init_is_a_typed_error_naming_the_path() {
        let d = tempfile::tempdir().unwrap();
        deps(d.path());
        std::fs::remove_file(d.path().join(KRUN_INIT)).unwrap();
        let e = spec(d.path()).validate(&LIMITS, d.path()).unwrap_err();
        assert!(
            matches!(
                e,
                VmError::MissingDependency {
                    name: KRUN_INIT,
                    ..
                }
            ),
            "{e:?}"
        );
        let msg = e.to_string();
        assert!(msg.contains("krun-init not found in the deps dir"), "{msg}");
        assert!(
            msg.contains(&d.path().join(KRUN_INIT).display().to_string()),
            "{msg}"
        );
    }

    #[test]
    fn limits_are_typed_errors() {
        let d = tempfile::tempdir().unwrap();
        deps(d.path());
        let mut s = spec(d.path());
        s.cpus = 17;
        assert!(matches!(
            s.validate(&LIMITS, d.path()),
            Err(VmError::TooManyCpus {
                requested: 17,
                max: 16
            })
        ));
        s.cpus = 0;
        assert!(matches!(
            s.validate(&LIMITS, d.path()),
            Err(VmError::TooManyCpus { .. }) | Err(VmError::InvalidSpec(_))
        ));
        s.cpus = 2;
        s.memory_mib = 9000;
        assert!(matches!(
            s.validate(&LIMITS, d.path()),
            Err(VmError::TooMuchMemory {
                requested: 9000,
                max: 8192
            })
        ));
        s.memory_mib = 16;
        assert!(matches!(
            s.validate(&LIMITS, d.path()),
            Err(VmError::TooLittleMemory { .. })
        ));
    }

    #[test]
    fn missing_disk_and_bad_ports_are_rejected() {
        let d = tempfile::tempdir().unwrap();
        deps(d.path());
        let mut s = spec(d.path());
        s.disks.push(Disk::raw(d.path().join("nope.ext4"), false));
        assert!(matches!(
            s.validate(&LIMITS, d.path()),
            Err(VmError::NotFound {
                what: "disk image",
                ..
            })
        ));
        s.disks.clear();
        for port in [0, 123] {
            s.vsock = vec![VsockBridge {
                guest_port: port,
                endpoint: d.path().join("a"),
            }];
            assert!(matches!(
                s.validate(&LIMITS, d.path()),
                Err(VmError::InvalidSpec(_))
            ));
        }
        s.vsock = vec![
            VsockBridge {
                guest_port: 1024,
                endpoint: d.path().join("a"),
            },
            VsockBridge {
                guest_port: 1024,
                endpoint: d.path().join("b"),
            },
        ];
        assert!(matches!(
            s.validate(&LIMITS, d.path()),
            Err(VmError::InvalidSpec(_))
        ));
    }

    #[test]
    fn long_unix_paths_fall_back_to_temp_and_net_path_is_checked() {
        let d = tempfile::tempdir().unwrap();
        deps(d.path());
        let mut s = spec(d.path());
        s.run_dir = d.path().join("x".repeat(120));
        let p = s.unix_socket_path(1024);
        assert!(p.as_os_str().len() <= MAX_UNIX_PATH || p.starts_with(std::env::temp_dir()));
        assert!(p.to_string_lossy().ends_with("-v1024.sock"));
        s.run_dir = d.path().join("run");
        assert_eq!(s.unix_socket_path(5), d.path().join("run").join("v5.sock"));
        s.net = Some(NetLink {
            socket: d.path().join("y".repeat(200)),
            mac: DEFAULT_MAC,
        });
        assert!(matches!(
            s.validate(&LIMITS, d.path()),
            Err(VmError::PathTooLong { .. })
        ));
    }

    #[test]
    fn paths_with_spaces_and_non_ascii_validate() {
        let d = tempfile::tempdir().unwrap();
        let dir = d.path().join("dir with spaces Vaća");
        std::fs::create_dir_all(&dir).unwrap();
        deps(&dir);
        let s = spec(&dir);
        s.validate(&LIMITS, &dir).unwrap();
    }

    #[test]
    fn spec_json_defaults() {
        let s: VmSpec = serde_json::from_str(
            r#"{"cpus":1,"memory_mib":256,"root_disk":{"path":"r.ext4"},"command":["/bin/sh"],"run_dir":"run"}"#,
        )
        .unwrap();
        assert_eq!(s.console, ConsoleMode::Pipes);
        assert!(!s.root_disk.read_only);
        let t: ConsoleMode = serde_json::from_str(r#"{"mode":"tty","cols":80,"rows":24}"#).unwrap();
        assert_eq!(t, ConsoleMode::Tty { cols: 80, rows: 24 });
    }

    #[test]
    fn shares_are_writable_unless_marked_read_only() {
        let s: Share = serde_json::from_str(r#"{"tag":"m","host_path":"C:\\x"}"#).unwrap();
        // Whoever does not say so leaves the folder as it is.
        assert!(!s.case_sensitive);
        let ours = s.clone().made_case_sensitive();
        assert!(ours.case_sensitive && !ours.read_only);
        let text = serde_json::to_string(&ours).unwrap();
        assert_eq!(serde_json::from_str::<Share>(&text).unwrap(), ours);
        assert_eq!(s, Share::new("m", r"C:\x"));
        assert!(!s.read_only);
        let ro = Share::read_only("m", r"C:\x");
        assert!(ro.read_only);
        let back: Share = serde_json::from_str(&serde_json::to_string(&ro).unwrap()).unwrap();
        assert_eq!(back, ro);
    }

    #[test]
    fn read_only_shares_validate_like_writable_ones() {
        let d = tempfile::tempdir().unwrap();
        deps(d.path());
        let mut s = spec(d.path());
        s.shares = vec![Share::new("rw", d.path()), Share::read_only("ro", d.path())];
        s.validate(&LIMITS, d.path()).unwrap();
        s.shares
            .push(Share::read_only("missing", d.path().join("nope")));
        assert!(matches!(
            s.validate(&LIMITS, d.path()),
            Err(VmError::NotFound {
                what: "share directory",
                ..
            })
        ));
        s.shares.pop();
        s.shares.push(Share::read_only("rw", d.path()));
        assert!(matches!(
            s.validate(&LIMITS, d.path()),
            Err(VmError::InvalidSpec(_))
        ));
    }
}
