//! Maps shared by every program (design §4.2–4.4). Names are the contract
//! with the relay (`exec-agent monitor`).

use aya_ebpf::{
    macros::map,
    maps::{Array, HashMap, LruHashMap, PerCpuArray, RingBuf},
};
use ksensor_common::{FileChange, PATH_LEN};

/// Every record, in order (start 8 MiB; the relay may resize at load).
#[map]
pub static EVENTS: RingBuf = RingBuf::with_byte_size(8 << 20, 0);

/// Records dropped because `EVENTS` was full, per CPU (heartbeat `lost`).
#[map]
pub static LOST: PerCpuArray<u64> = PerCpuArray::with_max_entries(1, 0);

/// The relay's tgid (entry 0; 0 = not set yet). Its own actions are not
/// recorded and it alone may touch the sensor.
#[map]
pub static RELAY_TGID: Array<u32> = Array::with_max_entries(1, 0);

/// The relay's credentials (`struct cred *`, entry 0), noted by `lsm/bpf`
/// whenever the relay calls `bpf()`: `task_prlimit` names its target only
/// by credentials.
#[map]
pub static RELAY_CRED: Array<u64> = Array::with_max_entries(1, 0);

/// Watched directory → index into `ksensor_common::decide::WATCHED_DIRS`
/// (written by the relay), plus roots of subtrees bind-mounted into one
/// (tagged by the sensor, R12).
/// Key: `ksensor_common::decide::watch_key(kernel dev, inode)` (inode
/// numbers alone repeat across filesystems).
#[map]
pub static WATCHED: HashMap<[u64; 2], u8> = HashMap::with_max_entries(4096, 0);

/// Filesystems attached inside a watched directory (kernel dev of the
/// superblock → watched index), tagged when the mount is attached (new,
/// bind or move; ruling R12) and untagged when the superblock is freed: a
/// walk that reaches the root of such a filesystem is under that watched
/// directory, wherever the task sees it later (pivot_root, bind mounts).
/// A bind of a subtree is tagged in `WATCHED` by its root dentry instead.
#[map]
pub static WATCHED_SB: HashMap<u64, u8> = HashMap::with_max_entries(1024, 0);

/// Entry 0: set (sticky) when a tag could not be stored (`WATCHED` or
/// `WATCHED_SB` full); every walk that would decide "not watched" is then
/// undecided and recorded (R8).
#[map]
pub static OVERFLOW: Array<u32> = Array::with_max_entries(1, 0);

/// Thread id → `op | DECIDED`: the current file call reached a decision
/// on its resolved object (an LSM path hook or `may_open`), so a failure
/// of it is not recorded again as undecided (ruling R11). Cleared at the
/// call's exit.
#[map]
pub static CALL_STATE: LruHashMap<u32, u32> = LruHashMap::with_max_entries(8192, 0);

/// The sensor's own program, map and link ids → `bpf::sensor_id` bits.
#[map]
pub static SENSOR_IDS: HashMap<u32, u8> = HashMap::with_max_entries(1024, 0);

/// One record waiting for its syscall result, per thread. Large enough for
/// every kind except `Exec` (built directly in the ring buffer).
#[repr(C)]
pub struct Pending {
    pub words: [u64; core::mem::size_of::<FileChange>() / 8],
}
const _: () = assert!(core::mem::size_of::<Pending>() == core::mem::size_of::<FileChange>());

/// Thread id → the record its current syscall is building (LRU: a thread
/// that dies inside a syscall cannot leak an entry for good). One entry per
/// thread that is inside a recorded syscall at the same moment; 8192 × 584
/// bytes is about 5 MiB of guest kernel memory (preallocated).
#[map]
pub static PENDING: LruHashMap<u32, Pending> = LruHashMap::with_max_entries(8192, 0);

/// Per-CPU scratch: a zeroed `Pending` to start a record from, and the
/// path builder's buffers.
#[repr(C)]
pub struct Scratch {
    pub zero: Pending,
    /// Path text is assembled here (twice `PATH_LEN` so every masked write
    /// stays inside).
    pub buf: [u8; 2 * PATH_LEN],
    /// Dentries collected by a walk, leaf first.
    pub dentries: [u64; crate::path::DEPTH],
    /// Component count of the current full walk (see `path::ks_full_walk`).
    pub walk_n: u64,
    /// Filesystem root a physical walk ended at (see `path::ks_phys_walk`).
    pub walk_root: u64,
    /// Decimal digits of the relay's tgid.
    pub digits: [u8; 16],
    /// A directory path (`files::ks_dir_of_dfd`).
    pub base: crate::path::PathField,
    /// A directory and a name joined (`files::ks_name_record`).
    pub join: [u8; ksensor_common::decide::NAME_BUF],
    /// All zero: copied over an `Exec` ring-buffer reservation.
    pub zero_exec: [u64; core::mem::size_of::<ksensor_common::Exec>() / 8],
}

#[map]
pub static SCRATCH: PerCpuArray<Scratch> = PerCpuArray::with_max_entries(1, 0);
