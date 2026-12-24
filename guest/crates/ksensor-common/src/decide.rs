//! Pure decisions and transformations the eBPF programs make, kept here so
//! they are unit-tested on the host (the programs call these same
//! functions).

use crate::{op, ARGV_LEN, MAX_ARGS};

/// Directories whose writes are recorded (audit rule set v1's watch list).
/// The relay puts each one's [`watch_key`] into the `WATCHED` map with its
/// index here as the value; a file hook that finds a watched ancestor builds the
/// path as `WATCHED_DIRS[index]` + the components below it.
pub const WATCHED_DIRS: [&str; 6] = [
    "/tmp",
    "/dev/shm",
    "/run",
    "/etc",
    "/root",
    "/usr/local/bin",
];

/// Size of the buffer a failed call's name is joined into (dir + "/" +
/// name), and that [`mentions_watched`] scans.
pub const NAME_BUF: usize = 512;

/// Each watched dir as (first 8 bytes, mask, next 8 bytes, mask, length),
/// little-endian, for the word compares of [`mentions_watched`].
const PATTERNS: [[u64; 5]; WATCHED_DIRS.len()] = {
    let mut out = [[0u64; 5]; WATCHED_DIRS.len()];
    let mut i = 0;
    while i < WATCHED_DIRS.len() {
        let b = WATCHED_DIRS[i].as_bytes();
        assert!(b.len() <= 16);
        let mut j = 0;
        while j < b.len() {
            let (w, m) = if j < 8 { (0, 1) } else { (2, 3) };
            out[i][w] |= (b[j] as u64) << (8 * (j % 8));
            out[i][m] |= 0xff << (8 * (j % 8));
            j += 1;
        }
        out[i][4] = b.len() as u64;
        i += 1;
    }
    out
};

/// Whether the first `len` bytes of `buf` contain any watched directory
/// (`/etc`, `/tmp`, ...) anywhere. Used for calls that fail before any LSM
/// hook, where only the name the caller passed is known: a substring match
/// over-records (`/x/etc/y`, `/var/run`) but never misses `//etc`,
/// `/./etc` or `a/../../etc` (ruling R8). Only for failures that never
/// reach a resolved object (a missing parent): refusals on an existing
/// object are decided on the object itself (`may_open`, LSM path hooks), which
/// also covers symlinks.
///
/// Branch-free inside the scan (masks behind `black_box`), so the verifier
/// walks it once. The scan covers the smallest of 64, 128, 256 or 512 bytes
/// that holds `len` (a name is usually short; failed calls are common, e.g.
/// `mkdir -p` of an existing folder).
pub fn mentions_watched(buf: &[u8; NAME_BUF], len: usize) -> bool {
    let len = if len > NAME_BUF { NAME_BUF } else { len };
    if len <= 64 {
        mentions_within::<64>(buf, len as u64)
    } else if len <= 128 {
        mentions_within::<128>(buf, len as u64)
    } else if len <= 256 {
        mentions_within::<256>(buf, len as u64)
    } else {
        mentions_within::<NAME_BUF>(buf, len as u64)
    }
}

/// [`mentions_watched`] for `len <= N`: start positions below `N` only.
#[inline(always)]
fn mentions_within<const N: usize>(buf: &[u8; NAME_BUF], len: u64) -> bool {
    let mask = NAME_BUF as u64 - 1;
    let mut found = 0u64;
    let mut i = 0u64;
    while i < N as u64 {
        let (mut w0, mut w1) = (0u64, 0u64);
        let mut k = 0u64;
        while k < 8 {
            w0 |= (buf[((i + k) & mask) as usize] as u64) << (8 * k);
            w1 |= (buf[((i + 8 + k) & mask) as usize] as u64) << (8 * k);
            k += 1;
        }
        let mut p = 0;
        while p < PATTERNS.len() {
            let [p0, m0, p1, m1, plen] = PATTERNS[p];
            let miss = bb(((w0 ^ p0) & m0) | ((w1 ^ p1) & m1));
            // Shift inputs and results go through `black_box`: a bare sign
            // shift becomes a compare and a branch again, and
            // (x | -x) >> 63 is recognised as x != 0.
            let hit = 1 ^ bb(bb(miss | miss.wrapping_neg()) >> 63);
            // i + plen <= len
            let fits = bb(bb((i + plen).wrapping_sub(len + 1)) >> 63);
            // Opaque to the compiler: otherwise it stops the scan once
            // `found` is set, a branch the verifier follows both ways.
            found = bb(found | (hit & fits));
            p += 1;
        }
        i += 1;
    }
    found != 0
}

/// The kernel's device number (`MKDEV(major, minor)`, `sb->s_dev`) of a
/// user-space `st_dev` (`new_encode_dev` / glibc `makedev`).
pub const fn kernel_dev(st_dev: u64) -> u32 {
    let major = ((st_dev >> 8) & 0xfff) | ((st_dev >> 32) & !0xfff);
    let minor = (st_dev & 0xff) | ((st_dev >> 12) & !0xff);
    ((major << 20) | (minor & 0xf_ffff)) as u32
}

/// Key of the `WATCHED` map: inode number and the kernel device number of
/// its filesystem (inode numbers alone repeat across filesystems: the root
/// of every tmpfs and devtmpfs is a small number).
pub const fn watch_key(kernel_dev: u32, ino: u64) -> [u64; 2] {
    [ino, kernel_dev as u64]
}

/// Value of a `WATCHED_SB` / `TAGGED` entry whose place could not be
/// decided when it was tagged: a walk that reaches it is undecided (R8).
pub const TAG_UNDECIDED: u8 = 0xff;

/// `CLONE_NEW*` flags (and `CLONE_NEWTIME`), the namespace part of
/// `clone` / `clone3` / `unshare` flags.
pub const CLONE_NEW_MASK: u64 = 0x0000_0080 // CLONE_NEWTIME
    | 0x0002_0000 // CLONE_NEWNS
    | 0x0200_0000 // CLONE_NEWCGROUP
    | 0x0400_0000 // CLONE_NEWUTS
    | 0x0800_0000 // CLONE_NEWIPC
    | 0x1000_0000 // CLONE_NEWUSER
    | 0x2000_0000 // CLONE_NEWPID
    | 0x4000_0000; // CLONE_NEWNET
pub const CLONE_NEWUSER: u64 = 0x1000_0000;
pub const CLONE_THREAD: u64 = 0x0001_0000;

/// The namespace flags of a `clone` flag word (0: not a namespace clone,
/// no record).
pub const fn ns_flags(clone_flags: u64) -> u64 {
    clone_flags & CLONE_NEW_MASK
}

/// Whether a signal to `target` (a tgid; `kill`'s pid argument) is
/// tampering: aimed at init or at the relay (`relay` 0 = no relay known).
pub const fn kill_is_tamper(target: i64, relay: u32) -> bool {
    target == 1 || (relay != 0 && target == relay as i64)
}

/// User-visible result of argv packing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Argv {
    pub argc: u16,
    pub len: u16,
    pub truncated: bool,
}

/// Turn the raw argument area copied from a new process (`copied` bytes of
/// `mm->arg_start..arg_end`, which is `full` bytes long) into the packed
/// form of [`crate::Exec::argv`]: `argc` words, each NUL-terminated,
/// nothing after the last NUL. A word cut by the buffer end is kept (its
/// last byte becomes NUL) and counted; more than [`MAX_ARGS`] words are cut
/// at that many. Either sets `truncated`. Bytes after `len` are zeroed.
///
/// Written without data-dependent branches inside the loops (masks
/// instead), so the eBPF verifier walks each loop once instead of once per
/// outcome. The loops run over the smallest of 256, 1024 or 4096 bytes
/// that holds `copied` (most argument areas are short; the sensor runs
/// this at every exec), and what lies beyond is zeroed by one fill.
pub fn pack_argv(buf: &mut [u8; ARGV_LEN], copied: usize, full: u64) -> Argv {
    let copied = if copied > ARGV_LEN { ARGV_LEN } else { copied };
    if copied <= 256 {
        pack_within::<256>(buf, copied as u64, full)
    } else if copied <= 1024 {
        pack_within::<1024>(buf, copied as u64, full)
    } else {
        pack_within::<ARGV_LEN>(buf, copied as u64, full)
    }
}

/// [`pack_argv`] for `copied <= N` (`N` a power of two, at most
/// `ARGV_LEN`).
#[inline(always)]
fn pack_within<const N: usize>(buf: &mut [u8; ARGV_LEN], copied: u64, full: u64) -> Argv {
    let max = MAX_ARGS as u64;
    let (mut argc, mut end) = (0u64, 0u64);
    let mut i = 0u64;
    while i < N as u64 {
        let b = buf[(i as usize) & (N - 1)] as u64;
        // Sign bits of differences; `black_box` keeps the compiler from
        // turning them back into compares and branches.
        let nul = bb(b.wrapping_sub(1)) >> 63; // b == 0
        let inside = bb(i.wrapping_sub(copied)) >> 63; // i < copied
        let room = bb(argc.wrapping_sub(max)) >> 63; // argc < MAX_ARGS
        let hit = nul & inside & room;
        argc += hit;
        let m = bb(0u64.wrapping_sub(hit));
        end = (end & !m) | ((i + 1) & m);
        i += 1;
    }
    // Bytes after the last NUL (a word cut by the buffer, or a missing
    // final NUL): keep the word, NUL-terminated.
    let partial = argc < max && end < copied;
    if partial {
        buf[((copied - 1) as usize) & (N - 1)] = 0;
        argc += 1;
        end = copied;
    }
    let truncated = partial || end < full;
    let mut j = 0u64;
    while j < N as u64 {
        let keep = bb(0u64.wrapping_sub(bb(j.wrapping_sub(end)) >> 63)); // j < end
        let k = (j as usize) & (N - 1);
        buf[k] &= keep as u8;
        j += 1;
    }
    if N < ARGV_LEN {
        buf[N..].fill(0);
    }
    Argv {
        argc: argc as u16,
        len: end as u16,
        truncated,
    }
}

#[inline(always)]
fn bb(v: u64) -> u64 {
    core::hint::black_box(v)
}

/// Credentials a set*id call asks for, as (real, effective, saved, fs) ids.
/// Used for a failed call that never reached the LSM hook (which supplies
/// the kernel's own new credentials otherwise). `-1` (`u32::MAX`) means
/// "unchanged". `args` are the syscall's first three arguments.
pub fn requested_ids(o: u16, args: [u64; 3], old: [u32; 4]) -> [u32; 4] {
    let a = |i: usize, keep: u32| -> u32 {
        let v = args[i] as u32;
        if v == u32::MAX {
            keep
        } else {
            v
        }
    };
    let [r, e, s, f] = old;
    match o {
        op::SETUID | op::SETGID => {
            let v = a(0, e);
            [v, v, v, v]
        }
        op::SETREUID | op::SETREGID => {
            let ne = a(1, e);
            [a(0, r), ne, s, ne]
        }
        op::SETRESUID | op::SETRESGID => {
            let ne = a(1, e);
            [a(0, r), ne, a(2, s), ne]
        }
        op::SETFSUID | op::SETFSGID => [r, e, s, a(0, f)],
        _ => old,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn packed(raw: &[u8], full: u64) -> (Argv, Vec<u8>) {
        let mut buf = [0xAAu8; ARGV_LEN];
        let n = raw.len().min(ARGV_LEN);
        buf[..n].copy_from_slice(&raw[..n]);
        let a = pack_argv(&mut buf, n, full);
        (a, buf.to_vec())
    }

    #[test]
    fn argv_whole() {
        let (a, b) = packed(b"ls\0-la\0\0/tmp\0", 13);
        assert_eq!(
            a,
            Argv {
                argc: 4,
                len: 13,
                truncated: false
            }
        );
        assert_eq!(&b[..13], b"ls\0-la\0\0/tmp\0");
        assert!(b[13..].iter().all(|&x| x == 0));
    }

    #[test]
    fn argv_cut_by_the_buffer_keeps_the_partial_word() {
        let mut raw = b"sh\0-c\0".to_vec();
        raw.extend(std::iter::repeat_n(b'x', ARGV_LEN));
        let (a, b) = packed(&raw, raw.len() as u64 + 1);
        assert!(a.truncated);
        assert_eq!(a.argc, 3);
        assert_eq!(usize::from(a.len), ARGV_LEN);
        assert_eq!(b[ARGV_LEN - 1], 0);
    }

    #[test]
    fn argv_over_max_args_is_cut_at_max_args() {
        let raw: Vec<u8> = (0..300).flat_map(|_| *b"a\0").collect();
        let (a, b) = packed(&raw, raw.len() as u64);
        assert!(a.truncated);
        assert_eq!(usize::from(a.argc), MAX_ARGS);
        assert_eq!(usize::from(a.len), MAX_ARGS * 2);
        assert!(b[MAX_ARGS * 2..].iter().all(|&x| x == 0));
    }

    #[test]
    fn argv_exactly_max_args_is_not_truncated() {
        let raw: Vec<u8> = (0..MAX_ARGS).flat_map(|_| *b"a\0").collect();
        let (a, _) = packed(&raw, raw.len() as u64);
        assert!(!a.truncated);
        assert_eq!(usize::from(a.argc), MAX_ARGS);
    }

    /// The reference: every start position of the whole buffer.
    fn mentions_everywhere(buf: &[u8; NAME_BUF], len: usize) -> bool {
        let s = &buf[..len.min(NAME_BUF)];
        WATCHED_DIRS
            .iter()
            .any(|d| s.windows(d.len()).any(|w| w == d.as_bytes()))
    }

    #[test]
    fn mentions_at_every_scan_bound_match_a_whole_buffer_search() {
        for at in [
            0usize, 1, 50, 60, 63, 64, 100, 120, 127, 128, 200, 250, 255, 256, 400, 500, 505,
        ] {
            for d in WATCHED_DIRS {
                let mut b = [b'a'; NAME_BUF];
                if at + d.len() > NAME_BUF {
                    continue;
                }
                b[at..at + d.len()].copy_from_slice(d.as_bytes());
                for len in [
                    at,
                    at + d.len() - 1,
                    at + d.len(),
                    at + d.len() + 1,
                    64,
                    65,
                    128,
                    129,
                    256,
                    257,
                    NAME_BUF,
                ] {
                    let len = len.min(NAME_BUF);
                    assert_eq!(
                        mentions_watched(&b, len),
                        mentions_everywhere(&b, len),
                        "{d} at {at}, len {len}"
                    );
                }
            }
        }
    }

    #[test]
    fn argv_at_every_loop_bound_matches_the_whole_buffer_walk() {
        // Areas that end at, just below and just above each loop bound,
        // with and without a final NUL, and garbage after `copied`.
        for n in [1, 255, 256, 257, 1023, 1024, 1025, ARGV_LEN - 1, ARGV_LEN] {
            for nul in [false, true] {
                let mut raw: Vec<u8> = (0..n)
                    .map(|i| if i % 31 == 30 { 0 } else { b'a' })
                    .collect();
                if nul {
                    raw[n - 1] = 0;
                }
                let (a, b) = packed(&raw, n as u64);
                let words = raw.iter().filter(|&&x| x == 0).count();
                let last = raw.iter().rposition(|&x| x == 0).map_or(0, |p| p + 1);
                let partial = last < n;
                assert_eq!(usize::from(a.argc), words + partial as usize, "{n} {nul}");
                assert_eq!(usize::from(a.len), n, "{n} {nul}");
                assert_eq!(a.truncated, partial, "{n} {nul}");
                assert_eq!(&b[..n - 1], &raw[..n - 1], "{n} {nul}");
                assert_eq!(b[n - 1], 0, "{n} {nul}");
                assert!(
                    b[n..].iter().all(|&x| x == 0),
                    "{n} {nul}: zeroed after len"
                );
            }
        }
    }

    #[test]
    fn argv_empty_and_missing_final_nul() {
        let (a, _) = packed(b"", 0);
        assert_eq!(
            a,
            Argv {
                argc: 0,
                len: 0,
                truncated: false
            }
        );
        let (a, b) = packed(b"abc", 3);
        assert_eq!((a.argc, a.len, a.truncated), (1, 3, true));
        assert_eq!(&b[..3], b"ab\0");
    }

    #[test]
    fn requested_ids_follow_the_call() {
        let old = [1000, 1000, 1000, 1000];
        let m = u32::MAX as u64;
        assert_eq!(requested_ids(op::SETUID, [0, 0, 0], old), [0; 4]);
        assert_eq!(
            requested_ids(op::SETREUID, [m, 0, 0], old),
            [1000, 0, 1000, 0]
        );
        assert_eq!(
            requested_ids(op::SETRESGID, [5, m, 7], old),
            [5, 1000, 7, 1000]
        );
        assert_eq!(
            requested_ids(op::SETFSUID, [0, 0, 0], old),
            [1000, 1000, 1000, 0]
        );
        assert_eq!(requested_ids(op::CAPSET, [0, 0, 0], old), old);
    }

    #[test]
    fn watch_key_uses_the_kernel_device_number() {
        // glibc makedev(8, 1) = 0x801; the kernel's MKDEV(8, 1) = 8 << 20 | 1.
        assert_eq!(kernel_dev(0x801), (8 << 20) | 1);
        // A large minor (tmpfs and other anonymous devices use 0:N).
        // major 0, minor 300
        let user = (300u64 & 0xff) | (300u64 & !0xff) << 12;
        assert_eq!(kernel_dev(user), 300);
        // Major > 255 and minor > 255.
        let (ma, mi) = (0x123u64, 0x4567u64);
        let user = (ma & 0xfff) << 8 | (ma & !0xfff) << 32 | (mi & 0xff) | (mi & !0xff) << 12;
        assert_eq!(kernel_dev(user), (0x123 << 20) | 0x4567);
        // Same inode number on two filesystems: different keys.
        assert_ne!(
            watch_key(kernel_dev(0x801), 2),
            watch_key(kernel_dev(0x802), 2)
        );
        assert_eq!(watch_key(5, 9), [9, 5]);
    }

    fn mentions(p: &str) -> bool {
        let mut b = [0u8; NAME_BUF];
        b[..p.len()].copy_from_slice(p.as_bytes());
        mentions_watched(&b, p.len())
    }

    #[test]
    fn failed_call_names_are_matched_by_watched_dir_substrings() {
        for yes in [
            "/etc/passwd",
            "//etc/passwd",
            "/./etc/x",
            "/home/u/../../etc/shadow",
            "/tmp",
            "/tmp/a/b",
            "/dev/shm/x",
            "/run/x",
            "/root/.ssh/authorized_keys",
            "/usr/local/bin/tool",
        ] {
            assert!(mentions(yes), "{yes}");
        }
        for no in [
            "/home/u/x",
            "/usr/local/sbin/x",
            "/et",
            "relative/name",
            "",
            "/dev/sh",
        ] {
            assert!(!mentions(no), "{no}");
        }
        // Only the first `len` bytes count.
        let mut b = [0u8; NAME_BUF];
        b[..11].copy_from_slice(b"/home/x/etc");
        assert!(!mentions_watched(&b, 4));
        assert!(mentions_watched(&b, 11));
        // A match at the very end of a full buffer.
        let mut b = [b'a'; NAME_BUF];
        b[NAME_BUF - 4..].copy_from_slice(b"/etc");
        assert!(mentions_watched(&b, NAME_BUF));
    }

    #[test]
    fn ns_and_kill_decisions() {
        assert_eq!(ns_flags(0x11 | CLONE_THREAD), 0, "plain fork/thread");
        assert_eq!(ns_flags(CLONE_NEWUSER | 0x11), CLONE_NEWUSER);
        assert_eq!(ns_flags(0x80), 0x80, "CLONE_NEWTIME");
        assert!(kill_is_tamper(1, 0));
        assert!(kill_is_tamper(77, 77));
        assert!(!kill_is_tamper(77, 0));
        assert!(!kill_is_tamper(0, 0), "process group 0 is not init");
        assert!(
            !kill_is_tamper(-1, 77),
            "kill(-1) target is resolved per task"
        );
    }
}

/// FNV-1a over `b`: how the sensor compares a dentry name with a fixed list
/// in one bounded pass (the eBPF side hashes at most [`CONTROL_NAME_MAX`]
/// bytes).
pub const fn name_hash(b: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    let mut i = 0;
    while i < b.len() {
        h ^= b[i] as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
        i += 1;
    }
    h
}

/// Longest name in [`CGROUP_V2_CONTROLS`].
pub const CONTROL_NAME_MAX: usize = 24;

/// cgroup v2 files whose write could kill, freeze or starve a task of the
/// cgroup: refused (at open and at every write) for any cgroup that holds
/// the relay or init (PID 1), design §4.4.
pub const CGROUP_V2_CONTROLS: [&str; 16] = [
    "cgroup.kill",
    "cgroup.freeze",
    "cpu.max",
    "cpu.max.burst",
    "cpu.weight",
    "cpu.weight.nice",
    "cpu.idle",
    "cpu.uclamp.max",
    "cpuset.cpus",
    "cpuset.cpus.partition",
    "cpuset.mems",
    "memory.max",
    "memory.high",
    "memory.oom.group",
    "pids.max",
    "io.max",
];

/// [`name_hash`] of each [`CGROUP_V2_CONTROLS`] entry.
pub const CGROUP_V2_CONTROL_HASHES: [u64; 16] = {
    let mut h = [0u64; 16];
    let mut i = 0;
    while i < 16 {
        h[i] = name_hash(CGROUP_V2_CONTROLS[i].as_bytes());
        i += 1;
    }
    h
};

/// Whether `name` is one of [`CGROUP_V2_CONTROLS`] (by hash, as the sensor
/// decides it).
pub fn is_cgroup_v2_control(name: &[u8]) -> bool {
    name.len() <= CONTROL_NAME_MAX && CGROUP_V2_CONTROL_HASHES.contains(&name_hash(name))
}

/// `PTRACE_MODE_READ` and `PTRACE_MODE_ATTACH` (`linux/ptrace.h`).
pub const PTRACE_MODE_READ: u64 = 0x01;
pub const PTRACE_MODE_ATTACH: u64 = 0x02;

/// Whether a ptrace-class access to init (PID 1) is refused: only attach
/// mode (ptrace itself, `/proc/1/mem`, `process_vm_*`, `pidfd_getfd`). Read
/// mode (`/proc/1/stat`, `io`, links that `ps` and `htop` read) is allowed;
/// `/proc/1/environ` and `/proc/1/fd/*` are refused by their own hooks.
pub const fn init_access_refused(mode: u64) -> bool {
    mode & PTRACE_MODE_ATTACH != 0
}

#[cfg(test)]
mod control_tests {
    use super::*;

    #[test]
    fn cgroup_controls_are_found_by_hash_and_nothing_else() {
        for n in CGROUP_V2_CONTROLS {
            assert!(n.len() <= CONTROL_NAME_MAX, "{n}");
            assert!(is_cgroup_v2_control(n.as_bytes()), "{n}");
        }
        for n in [
            "cgroup.procs",
            "cgroup.threads",
            "cgroup.subtree_control",
            "cgroup.controllers",
            "cpu.stat",
            "memory.current",
            "memory.events",
            "pids.current",
            "cgroup.kil",
            "",
        ] {
            assert!(!is_cgroup_v2_control(n.as_bytes()), "{n}");
        }
        let mut h = CGROUP_V2_CONTROL_HASHES.to_vec();
        h.sort();
        h.dedup();
        assert_eq!(h.len(), CGROUP_V2_CONTROLS.len(), "no collision");
    }

    #[test]
    fn init_is_refused_only_in_attach_mode() {
        assert!(!init_access_refused(0x01)); // PTRACE_MODE_READ
        assert!(!init_access_refused(0x01 | 0x04)); // READ | NOAUDIT
        assert!(!init_access_refused(0x01 | 0x08)); // READ | FSCREDS
        assert!(init_access_refused(0x02)); // ATTACH
        assert!(init_access_refused(0x02 | 0x10)); // ATTACH | REALCREDS
    }
}
