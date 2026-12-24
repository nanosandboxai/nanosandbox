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

/// The relay's `task_struct`, noted like [`RELAY_CRED`]: `file_open` finds
/// its cgroup through it.
#[map]
pub static RELAY_TASK: Array<u64> = Array::with_max_entries(1, 0);

/// Init's (PID 1) `task_struct`, noted at its first `open` after the
/// sensor is attached: its cgroup is protected like the relay's.
#[map]
pub static INIT_TASK: Array<u64> = Array::with_max_entries(1, 0);

/// Watched directory → index into `ksensor_common::decide::WATCHED_DIRS`
/// (written by the relay only).
/// Key: `ksensor_common::decide::watch_key(kernel dev, inode)` (inode
/// numbers alone repeat across filesystems).
#[map]
pub static WATCHED: HashMap<[u64; 2], u8> = HashMap::with_max_entries(64, 0);

/// Ruling R14: tags put where mount ancestry is lost. A `pivot_root` makes
/// the new root the namespace root, so no walk can climb above it any
/// more; `lsm/sb_pivotroot` therefore decides the new root in the view
/// before the pivot and, when it is (or may be) under a watched directory,
/// tags it (and the relay tags, at start-up, the mounts already inside
/// watched directories, through `lsm/sb_statfs`).
///
/// `WATCHED_SB`: a new root that is a whole filesystem. Key: the address
/// of its `struct super_block`; value: the watched index, or
/// `decide::TAG_UNDECIDED`. Removed by `lsm/sb_free_security` of that very
/// superblock (a device number would be released before the superblock is
/// freed and could be reused by a new, tagged one in between).
#[map]
pub static WATCHED_SB: HashMap<u64, u8> = HashMap::with_max_entries(1024, 0);

/// The root of a mount that is not a whole filesystem (a bind of a
/// directory or of a file, ruling R15): key the address of its `struct
/// inode`, value as in `WATCHED_SB`. An address cannot be reused while the
/// inode exists, and `lsm/inode_free_security` of that very inode removes
/// the entry (every inode of a filesystem is freed before its superblock,
/// and the root of a mount is pinned while it is mounted). The physical
/// walk checks every component of a filesystem listed in `TAGGED_SB`, so a
/// write through any other path to the tagged tree (the bind's source) is
/// found as well.
#[map]
pub static TAGGED: HashMap<u64, u8> = HashMap::with_max_entries(1024, 0);

/// Superblocks (by address) that hold at least one `TAGGED` inode: only
/// their walks pay a `TAGGED` lookup per component. Removed by
/// `lsm/sb_free_security`.
#[map]
pub static TAGGED_SB: HashMap<u64, u8> = HashMap::with_max_entries(1024, 0);

/// Entry 0: set (sticky, once, atomically) when a tag could not be stored
/// (`WATCHED_SB` or `TAGGED` full); every walk that would decide "not
/// watched" is then undecided and recorded (R8).
#[map]
pub static OVERFLOW: Array<u64> = Array::with_max_entries(1, 0);

/// Entry 0, written by the relay only: `watched index + 1` while it tags a
/// mount at start-up with `statfs(2)` on its mount point (0: no request).
/// `lsm/sb_statfs` consumes it (sets it back to 0), so a stacking
/// filesystem's nested statfs of its layer is not tagged as well.
#[map]
pub static TAG_REQ: Array<u32> = Array::with_max_entries(1, 0);

/// Thread id → `op | DECIDED`: the current file call reached a decision
/// on its resolved object (an LSM path hook or `may_open`), so a failure
/// of it is not recorded again as undecided (ruling R11). Cleared at the
/// call's exit.
#[map]
pub static CALL_STATE: LruHashMap<u32, u32> = LruHashMap::with_max_entries(8192, 0);

/// Thread id → 1: the exec in progress is an `execveat` (noted by
/// `lsm/file_open` at the open of the executable, `__FMODE_EXEC` in its
/// `f_flags`). On x86_64 the ELF
/// loader rewrites the saved syscall number to `execve` before
/// `sched_process_exec` runs (`set_personality_64bit`), so the number can
/// no longer tell. Taken by `sched_process_exec`, cleared at the call's
/// exit.
#[map]
pub static EXEC_AT: LruHashMap<u32, u8> = LruHashMap::with_max_entries(1024, 0);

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
