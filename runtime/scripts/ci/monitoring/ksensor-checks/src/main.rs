//! In-guest drivers for the eBPF kernel sensor's live checks (design
//! 2026-12-21 §7 items 0 and 2). Run as root in the guest.
//!
//! `ksensor-checks parity <dir>`: every syscall of the replaced audit rule
//! set v1, once succeeding and once failing, each in its own child process
//! that makes exactly that one call (raw `syscall()`; any preparation uses
//! other syscalls). Prints `CALL <pid> <op> <ok|fail> <result>` (result as
//! the kernel returned it: a value, or `-errno`), or `SKIP <op> <ok|fail>
//! <reason>` where the kernel cannot produce that outcome. `<dir>` must be
//! under a watched directory (`/tmp`).
//!
//! `ksensor-checks tamper <dir>`: as guest root, every way to blind,
//! detach or kill the sensor the design names, each in its own child.
//! Prints `CALL <pid> <op> <denied|ok> <result>` for single calls and
//! `MULTI <pid> bpf <denied> <allowed>` for the get-fd-by-id sweeps;
//! `RELAY <pid>` first and `ALIVE <yes|no>` at the end.
//!
//! `ksensor-checks move-tree <src> <dst>` and `anon-write <src> <name>`:
//! the new mount API (`open_tree`/`move_mount`), which busybox lacks, for
//! the mount-tagging cases of ../fs-local-e2e.sh.
//!
//! The shell scripts match these lines against the sandbox's activity log.
use ksensor_common::{op, sysno};
use std::ffi::CString;
use std::io::Write;

#[cfg(target_arch = "aarch64")]
const ARCH: sysno::Arch = sysno::Arch::Aarch64;
#[cfg(target_arch = "x86_64")]
const ARCH: sysno::Arch = sysno::Arch::X86_64;

const NOBODY: u64 = 65534;

fn errno() -> i64 {
    std::io::Error::last_os_error().raw_os_error().unwrap_or(0) as i64
}

/// A raw syscall by number: the result, or `-errno`.
fn raw(nr: i64, a: [u64; 6]) -> i64 {
    // SAFETY: the callers pass arguments valid for the syscall (pointers
    // into live buffers, or values the kernel only reads).
    let r = unsafe { libc::syscall(nr as libc::c_long, a[0], a[1], a[2], a[3], a[4], a[5]) };
    if r < 0 {
        -errno()
    } else {
        r as i64
    }
}

/// Syscall `o` of the sensor's table, if this arch has it.
fn nr(o: u16) -> Option<i64> {
    sysno::nr_of(ARCH, o).map(i64::from)
}

fn sc(o: u16, a: [u64; 6]) -> i64 {
    raw(nr(o).expect("syscall of this arch"), a)
}

fn a(v: &[u64]) -> [u64; 6] {
    let mut r = [0u64; 6];
    r[..v.len()].copy_from_slice(v);
    r
}

fn cs(s: &str) -> CString {
    CString::new(s).unwrap()
}

/// A C string that lives for the rest of the process (children only).
fn p(s: &str) -> u64 {
    Box::leak(cs(s).into_boxed_c_str()).as_ptr() as u64
}

const AT_FDCWD: u64 = libc::AT_FDCWD as i64 as u64;

/// Run `f` in a child process; its result comes back over a close-on-exec
/// pipe (no bytes: the child exec'd, result 0). Returns (pid, result).
fn child(f: impl FnOnce() -> i64) -> (i32, i64) {
    let mut fds = [0i32; 2];
    // SAFETY: fds is a valid 2-element array.
    assert_eq!(unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC) }, 0);
    // SAFETY: single-threaded process.
    let pid = unsafe { libc::fork() };
    assert!(pid >= 0, "fork");
    if pid == 0 {
        // SAFETY: valid fds.
        unsafe { libc::close(fds[0]) };
        let r = f();
        let b = r.to_le_bytes();
        // SAFETY: b is 8 valid bytes; _exit never returns.
        unsafe {
            libc::write(fds[1], b.as_ptr().cast(), 8);
            libc::_exit(0);
        }
    }
    // SAFETY: valid fds and buffer.
    unsafe { libc::close(fds[1]) };
    let mut b = [0u8; 8];
    let mut got = 0usize;
    while got < 8 {
        // SAFETY: reading into the rest of `b`.
        let n = unsafe { libc::read(fds[0], b[got..].as_mut_ptr().cast(), 8 - got) };
        if n <= 0 {
            break;
        }
        got += n as usize;
    }
    // SAFETY: valid fd; status pointer valid.
    unsafe {
        libc::close(fds[0]);
        let mut st = 0;
        libc::waitpid(pid, &mut st, 0);
    }
    (pid, if got == 8 { i64::from_le_bytes(b) } else { 0 })
}

fn out(line: String) {
    let mut o = std::io::stdout().lock();
    let _ = writeln!(o, "{line}");
    let _ = o.flush();
}

fn call(name: &str, want: &str, f: impl FnOnce() -> i64) {
    let (pid, r) = child(f);
    out(format!("CALL {pid} {name} {want} {r}"));
}

fn skip(name: &str, want: &str, why: &str) {
    out(format!("SKIP {name} {want} {why}"));
}

/// Drop to `nobody` (all three uids, so every capability goes) with a call
/// other than `except`, so the tested call stays the only one of its kind.
fn drop_root(except: u16) {
    let r = if except == op::SETRESUID {
        sc(op::SETUID, a(&[NOBODY]))
    } else {
        sc(op::SETRESUID, a(&[NOBODY, NOBODY, NOBODY]))
    };
    assert_eq!(r, 0, "drop to nobody");
}

fn write_file(path: &str, data: &[u8]) {
    std::fs::write(path, data).unwrap_or_else(|e| panic!("write {path}: {e}"));
}

fn open_fd(path: &str, flags: i32) -> u64 {
    let c = cs(path);
    // SAFETY: valid C string.
    let fd = unsafe { libc::open(c.as_ptr(), flags | libc::O_CLOEXEC, 0o644) };
    assert!(fd >= 0, "open {path}: {}", errno());
    // Children inherit it; the exec cases are the only ones that exec.
    // SAFETY: valid fd.
    unsafe { libc::fcntl(fd, libc::F_SETFD, 0) };
    fd as u64
}

fn sockaddr_in(ip: [u8; 4], port: u16) -> libc::sockaddr_in {
    libc::sockaddr_in {
        sin_family: libc::AF_INET as libc::sa_family_t,
        sin_port: port.to_be(),
        sin_addr: libc::in_addr {
            s_addr: u32::from_ne_bytes(ip),
        },
        sin_zero: [0; 8],
    }
}

fn socket(ty: i32) -> u64 {
    // SAFETY: plain socket().
    let fd = unsafe { libc::socket(libc::AF_INET, ty, 0) };
    assert!(fd >= 0);
    fd as u64
}

const SIN_LEN: u64 = std::mem::size_of::<libc::sockaddr_in>() as u64;

/// A TCP listener on 127.0.0.1 with one connection waiting to be accepted
/// (made with libc calls in the parent: their events carry its pid).
fn pending_listener() -> u64 {
    let l = socket(libc::SOCK_STREAM);
    let sa = sockaddr_in([127, 0, 0, 1], 0);
    // SAFETY: valid sockaddr and lengths.
    unsafe {
        assert_eq!(
            libc::bind(
                l as i32,
                (&sa as *const libc::sockaddr_in).cast(),
                SIN_LEN as u32
            ),
            0
        );
        assert_eq!(libc::listen(l as i32, 4), 0);
        let mut got: libc::sockaddr_in = std::mem::zeroed();
        let mut len = SIN_LEN as u32;
        libc::getsockname(
            l as i32,
            (&mut got as *mut libc::sockaddr_in).cast(),
            &mut len,
        );
        let c = socket(libc::SOCK_STREAM);
        assert_eq!(
            libc::connect(c as i32, (&got as *const libc::sockaddr_in).cast(), len),
            0
        );
    }
    l
}

/// The parity check (design §7 item 0).
fn parity(dir: &str) {
    let d = |n: &str| format!("{dir}/{n}");
    std::fs::create_dir_all(dir).unwrap();
    for sub in ["m", "u", "pr", "f"] {
        std::fs::create_dir_all(d(sub)).unwrap();
    }
    let v1: &[u16] = &[
        op::EXECVE,
        op::EXECVEAT,
        op::CONNECT,
        op::BIND,
        op::ACCEPT,
        op::ACCEPT4,
        op::SETUID,
        op::SETGID,
        op::SETREUID,
        op::SETREGID,
        op::SETRESUID,
        op::SETRESGID,
        op::SETFSUID,
        op::SETFSGID,
        op::CAPSET,
        op::UNSHARE,
        op::SETNS,
        op::PTRACE,
        op::PROCESS_VM_WRITEV,
        op::KILL,
        op::TGKILL,
        op::TKILL,
        op::MOUNT,
        op::UMOUNT2,
        op::PIVOT_ROOT,
        op::CHROOT,
        op::BPF,
        op::PERF_EVENT_OPEN,
        op::MEMFD_CREATE,
        op::IO_URING_SETUP,
        op::REBOOT,
        op::INIT_MODULE,
        op::FINIT_MODULE,
        op::DELETE_MODULE,
        op::OPEN,
        op::OPENAT,
        op::OPENAT2,
        op::CREAT,
        op::TRUNCATE,
        op::FTRUNCATE,
        op::RENAME,
        op::RENAMEAT,
        op::RENAMEAT2,
        op::UNLINK,
        op::UNLINKAT,
        op::MKDIR,
        op::MKDIRAT,
        op::RMDIR,
        op::LINK,
        op::LINKAT,
        op::SYMLINK,
        op::SYMLINKAT,
        op::CHMOD,
        op::FCHMOD,
        op::FCHMODAT,
        op::CHOWN,
        op::FCHOWN,
        op::LCHOWN,
        op::FCHOWNAT,
        op::SETXATTR,
        op::LSETXATTR,
        op::FSETXATTR,
    ];
    let envp = [std::ptr::null::<libc::c_char>()];
    for &o in v1 {
        let name = op::name(o).unwrap();
        if nr(o).is_none() {
            let why = format!("no {name} syscall on {ARCH:?}");
            skip(name, "ok", &why);
            skip(name, "fail", &why);
            continue;
        }
        let f = |n: &str| d(&format!("f/{name}-{n}"));
        match o {
            op::EXECVE | op::EXECVEAT => {
                for (want, path) in [("ok", "/bin/true"), ("fail", "/nonexistent/kp")] {
                    call(name, want, || {
                        let argv = [p("true"), 0];
                        if o == op::EXECVE {
                            sc(o, a(&[p(path), argv.as_ptr() as u64, envp.as_ptr() as u64]))
                        } else {
                            sc(
                                o,
                                a(&[
                                    AT_FDCWD,
                                    p(path),
                                    argv.as_ptr() as u64,
                                    envp.as_ptr() as u64,
                                    0,
                                ]),
                            )
                        }
                    });
                }
            }
            op::CONNECT => {
                call(name, "ok", || {
                    let sa = sockaddr_in([127, 0, 0, 1], 9);
                    sc(
                        o,
                        a(&[socket(libc::SOCK_DGRAM), &sa as *const _ as u64, SIN_LEN]),
                    )
                });
                call(name, "fail", || {
                    let sa = sockaddr_in([127, 0, 0, 1], 1);
                    sc(
                        o,
                        a(&[socket(libc::SOCK_STREAM), &sa as *const _ as u64, SIN_LEN]),
                    )
                });
            }
            op::BIND => {
                for (want, ip) in [("ok", [127, 0, 0, 1]), ("fail", [192, 0, 2, 1])] {
                    call(name, want, || {
                        let sa = sockaddr_in(ip, 0);
                        sc(
                            o,
                            a(&[socket(libc::SOCK_DGRAM), &sa as *const _ as u64, SIN_LEN]),
                        )
                    });
                }
            }
            op::ACCEPT | op::ACCEPT4 => {
                let l = pending_listener();
                call(name, "ok", || sc(o, a(&[l, 0, 0, 0])));
                call(name, "fail", || {
                    sc(o, a(&[socket(libc::SOCK_DGRAM), 0, 0, 0]))
                });
            }
            op::SETUID | op::SETGID => {
                call(name, "ok", || sc(o, a(&[0])));
                // Group 0 is still this process's own group, which needs no
                // privilege; group 1 does.
                let id = if matches!(o, op::SETGID | op::SETREGID | op::SETRESGID) {
                    1
                } else {
                    0
                };
                call(name, "fail", || {
                    drop_root(o);
                    sc(o, a(&[id]))
                });
            }
            op::SETREUID | op::SETREGID => {
                call(name, "ok", || sc(o, a(&[0, 0])));
                // Group 0 is still this process's own group, which needs no
                // privilege; group 1 does.
                let id = if matches!(o, op::SETGID | op::SETREGID | op::SETRESGID) {
                    1
                } else {
                    0
                };
                call(name, "fail", || {
                    drop_root(o);
                    sc(o, a(&[id, id]))
                });
            }
            op::SETRESUID | op::SETRESGID => {
                call(name, "ok", || sc(o, a(&[0, 0, 0])));
                // Group 0 is still this process's own group, which needs no
                // privilege; group 1 does.
                let id = if matches!(o, op::SETGID | op::SETREGID | op::SETRESGID) {
                    1
                } else {
                    0
                };
                call(name, "fail", || {
                    drop_root(o);
                    sc(o, a(&[id, id, id]))
                });
            }
            op::SETFSUID | op::SETFSGID => {
                call(name, "ok", || sc(o, a(&[0])));
                skip(
                    name,
                    "fail",
                    "the kernel never fails it (it returns the old id)",
                );
            }
            op::CAPSET => {
                let caps = |drop: bool| {
                    move || {
                        let mut hdr = [0x2008_0522u32, 0];
                        let mut data = [0u32; 6];
                        // SAFETY: header and two-element data array of v3.
                        unsafe {
                            libc::syscall(libc::SYS_capget, hdr.as_mut_ptr(), data.as_mut_ptr())
                        };
                        if drop {
                            drop_root(op::CAPSET);
                        }
                        sc(op::CAPSET, a(&[hdr.as_ptr() as u64, data.as_ptr() as u64]))
                    }
                };
                call(name, "ok", caps(false));
                call(name, "fail", caps(true));
            }
            op::UNSHARE => {
                call(name, "ok", || sc(o, a(&[libc::CLONE_NEWUTS as u64])));
                call(name, "fail", || {
                    drop_root(o);
                    sc(o, a(&[libc::CLONE_NEWUTS as u64]))
                });
            }
            op::SETNS => {
                let fd = open_fd("/proc/self/ns/uts", libc::O_RDONLY);
                call(name, "ok", || sc(o, a(&[fd, libc::CLONE_NEWUTS as u64])));
                call(name, "fail", || sc(o, a(&[fd, libc::CLONE_NEWNET as u64])));
            }
            op::PTRACE => {
                call(name, "ok", || sc(o, a(&[libc::PTRACE_TRACEME as u64])));
                call(name, "fail", || {
                    sc(o, a(&[libc::PTRACE_PEEKDATA as u64, 0x7fff_fff0, 0, 0]))
                });
            }
            op::PROCESS_VM_WRITEV => {
                for (want, own) in [("ok", true), ("fail", false)] {
                    call(name, want, move || {
                        let mut buf = [7u8; 16];
                        let src = [9u8; 16];
                        let l = libc::iovec {
                            iov_base: src.as_ptr() as *mut _,
                            iov_len: 16,
                        };
                        let r = libc::iovec {
                            iov_base: buf.as_mut_ptr().cast(),
                            iov_len: 16,
                        };
                        // SAFETY: getpid has no arguments.
                        let pid = if own {
                            (unsafe { libc::getpid() }) as u64
                        } else {
                            0x7fff_fff0
                        };
                        sc(
                            o,
                            a(&[pid, &l as *const _ as u64, 1, &r as *const _ as u64, 1, 0]),
                        )
                    });
                }
            }
            op::KILL | op::TKILL => {
                call(name, "ok", || sc(o, a(&[1, 0])));
                call(name, "fail", || {
                    drop_root(o);
                    sc(o, a(&[1, 0]))
                });
            }
            op::TGKILL => {
                call(name, "ok", || sc(o, a(&[1, 1, 0])));
                call(name, "fail", || {
                    drop_root(o);
                    sc(o, a(&[1, 1, 0]))
                });
            }
            op::MOUNT => {
                let ok = d("m");
                let bad = d("nodir");
                call(name, "ok", || {
                    sc(o, a(&[p("none"), p(&ok), p("tmpfs"), 0, p("size=1m")]))
                });
                call(name, "fail", || {
                    sc(o, a(&[p("none"), p(&bad), p("tmpfs"), 0, 0]))
                });
                let c = cs(&ok);
                // SAFETY: valid C string.
                unsafe { libc::umount2(c.as_ptr(), 0) };
            }
            op::UMOUNT2 => {
                let u = d("u");
                let (cu, ct) = (cs(&u), cs("tmpfs"));
                // SAFETY: valid C strings.
                let m = unsafe {
                    libc::mount(ct.as_ptr(), cu.as_ptr(), ct.as_ptr(), 0, std::ptr::null())
                };
                assert_eq!(m, 0, "mount for umount2: {}", errno());
                call(name, "ok", || sc(o, a(&[p(&u), 0])));
                call(name, "fail", || sc(o, a(&[p(&u), 0])));
            }
            op::PIVOT_ROOT => {
                let new = d("pr");
                call(name, "ok", || {
                    // Preparation with other calls: a private mount namespace
                    // and a tmpfs to pivot into.
                    assert_eq!(sc(op::UNSHARE, a(&[libc::CLONE_NEWNS as u64])), 0);
                    let (none, root) = (cs("none"), cs("/"));
                    let (cn, ct) = (cs(&new), cs("tmpfs"));
                    // SAFETY: valid C strings.
                    unsafe {
                        libc::mount(
                            none.as_ptr(),
                            root.as_ptr(),
                            std::ptr::null(),
                            libc::MS_REC | libc::MS_PRIVATE,
                            std::ptr::null(),
                        );
                        assert_eq!(
                            libc::mount(ct.as_ptr(), cn.as_ptr(), ct.as_ptr(), 0, std::ptr::null()),
                            0
                        );
                    }
                    let old = format!("{new}/old");
                    std::fs::create_dir(&old).unwrap();
                    sc(o, a(&[p(&new), p(&old)]))
                });
                let bad = d("nodir");
                call(name, "fail", || sc(o, a(&[p(&bad), p(&bad)])));
            }
            op::CHROOT => {
                call(name, "ok", || sc(o, a(&[p("/")])));
                let bad = d("nodir");
                call(name, "fail", || sc(o, a(&[p(&bad)])));
            }
            op::BPF => {
                call(name, "ok", || {
                    // BPF_MAP_CREATE of a one-entry array.
                    let mut attr = [0u32; 32];
                    attr[..4].copy_from_slice(&[2, 4, 4, 1]);
                    sc(o, a(&[0, attr.as_ptr() as u64, 128]))
                });
                call(name, "fail", || {
                    let attr = [0u32; 32];
                    sc(o, a(&[0xffff, attr.as_ptr() as u64, 128]))
                });
            }
            op::PERF_EVENT_OPEN => {
                // A software dummy event on this task, user space only (the
                // sensor refuses events that observe the kernel).
                let perf = |size: u32| {
                    move || {
                        let mut attr = [0u64; 16];
                        attr[0] = 1 | (u64::from(size) << 32); // PERF_TYPE_SOFTWARE
                        attr[1] = 9; // PERF_COUNT_SW_DUMMY
                        attr[5] = (1 << 0) | (1 << 5) | (1 << 6); // disabled, exclude_kernel, exclude_hv
                        sc(
                            op::PERF_EVENT_OPEN,
                            a(&[attr.as_ptr() as u64, 0, u64::MAX, u64::MAX, 0]),
                        )
                    }
                };
                call(name, "ok", perf(128));
                call(name, "fail", perf(1));
            }
            op::MEMFD_CREATE => {
                call(name, "ok", || sc(o, a(&[p("kp"), 0])));
                call(name, "fail", || sc(o, a(&[p("kp"), 0xffff_ffff])));
            }
            op::IO_URING_SETUP => {
                let sysctl = "/proc/sys/kernel/io_uring_disabled";
                let before = std::fs::read_to_string(sysctl).unwrap_or_default();
                let uring = || {
                    let params = [0u8; 120];
                    sc(op::IO_URING_SETUP, a(&[1, params.as_ptr() as u64]))
                };
                if std::fs::write(sysctl, "0").is_ok() {
                    call(name, "ok", uring);
                    write_file(sysctl, before.trim().as_bytes());
                } else {
                    skip(name, "ok", "cannot lower kernel.io_uring_disabled");
                }
                call(name, "fail", uring);
            }
            op::REBOOT => {
                // LINUX_REBOOT_CMD_CAD_OFF: harmless.
                call(name, "ok", || sc(o, a(&[0xfee1_dead, 672_274_793, 0, 0])));
                call(name, "fail", || sc(o, a(&[1, 2, 0, 0])));
            }
            op::INIT_MODULE | op::FINIT_MODULE | op::DELETE_MODULE => {
                skip(
                    name,
                    "ok",
                    "loadable modules are compiled out (CONFIG_MODULES=n)",
                );
                call(name, "fail", || match o {
                    op::INIT_MODULE => sc(o, a(&[0, 0, p("")])),
                    op::FINIT_MODULE => sc(o, a(&[u64::MAX, p(""), 0])),
                    _ => sc(o, a(&[p("kp"), 0])),
                });
            }
            op::OPEN | op::OPENAT | op::OPENAT2 | op::CREAT => {
                let new = f("new");
                let old = f("old");
                write_file(&old, b"x");
                let wr = (libc::O_WRONLY | libc::O_CREAT) as u64;
                let excl = (libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL) as u64;
                let go = move |path: String, flags: u64| match o {
                    op::OPEN => sc(o, a(&[p(&path), flags, 0o644])),
                    op::OPENAT => sc(o, a(&[AT_FDCWD, p(&path), flags, 0o644])),
                    op::OPENAT2 => {
                        let how = [flags, 0o644, 0];
                        sc(o, a(&[AT_FDCWD, p(&path), how.as_ptr() as u64, 24]))
                    }
                    _ => sc(o, a(&[p(&path), 0o644])),
                };
                call(name, "ok", || go(new, wr));
                if o == op::CREAT {
                    let dirp = d("f");
                    call(name, "fail", || go(dirp, 0));
                } else {
                    call(name, "fail", || go(old, excl));
                }
            }
            op::TRUNCATE => {
                let old = f("old");
                write_file(&old, b"xx");
                call(name, "ok", || sc(o, a(&[p(&old), 0])));
                let bad = f("missing");
                call(name, "fail", || sc(o, a(&[p(&bad), 0])));
            }
            op::FTRUNCATE => {
                let old = f("old");
                write_file(&old, b"xx");
                let w = open_fd(&old, libc::O_WRONLY);
                let r = open_fd(&old, libc::O_RDONLY);
                call(name, "ok", || sc(o, a(&[w, 0])));
                call(name, "fail", || sc(o, a(&[r, 0])));
            }
            op::RENAME | op::RENAMEAT | op::RENAMEAT2 => {
                let (old, new, bad) = (f("old"), f("new"), f("missing"));
                write_file(&old, b"x");
                let go = move |from: String, to: String| match o {
                    op::RENAME => sc(o, a(&[p(&from), p(&to)])),
                    op::RENAMEAT => sc(o, a(&[AT_FDCWD, p(&from), AT_FDCWD, p(&to)])),
                    _ => sc(o, a(&[AT_FDCWD, p(&from), AT_FDCWD, p(&to), 0])),
                };
                let n2 = new.clone();
                call(name, "ok", || go(old, new));
                call(name, "fail", || go(bad, n2));
            }
            op::UNLINK | op::UNLINKAT | op::RMDIR => {
                let (old, bad) = (f("old"), f("missing"));
                if o == op::RMDIR {
                    std::fs::create_dir_all(&old).unwrap();
                } else {
                    write_file(&old, b"x");
                }
                let go = move |path: String| match o {
                    op::UNLINKAT => sc(o, a(&[AT_FDCWD, p(&path), 0])),
                    _ => sc(o, a(&[p(&path)])),
                };
                call(name, "ok", || go(old));
                call(name, "fail", || go(bad));
            }
            op::MKDIR | op::MKDIRAT => {
                let (new, old) = (f("new"), f("old"));
                std::fs::create_dir_all(&old).unwrap();
                let go = move |path: String| match o {
                    op::MKDIRAT => sc(o, a(&[AT_FDCWD, p(&path), 0o755])),
                    _ => sc(o, a(&[p(&path), 0o755])),
                };
                call(name, "ok", || go(new));
                call(name, "fail", || go(old));
            }
            op::LINK | op::LINKAT | op::SYMLINK | op::SYMLINKAT => {
                let (target, new, taken) = (f("target"), f("new"), f("taken"));
                write_file(&target, b"x");
                write_file(&taken, b"x");
                let go = move |from: String, to: String| match o {
                    op::LINK | op::SYMLINK => sc(o, a(&[p(&from), p(&to)])),
                    op::LINKAT => sc(o, a(&[AT_FDCWD, p(&from), AT_FDCWD, p(&to), 0])),
                    _ => sc(o, a(&[p(&from), AT_FDCWD, p(&to)])),
                };
                let t2 = target.clone();
                call(name, "ok", || go(target, new));
                call(name, "fail", || go(t2, taken));
            }
            op::CHMOD | op::FCHMODAT | op::CHOWN | op::LCHOWN | op::FCHOWNAT => {
                let (old, bad) = (f("old"), f("missing"));
                write_file(&old, b"x");
                let go = move |path: String| match o {
                    op::CHMOD => sc(o, a(&[p(&path), 0o600])),
                    op::FCHMODAT => sc(o, a(&[AT_FDCWD, p(&path), 0o600])),
                    op::FCHOWNAT => sc(o, a(&[AT_FDCWD, p(&path), 0, 0, 0])),
                    _ => sc(o, a(&[p(&path), 0, 0])),
                };
                call(name, "ok", || go(old));
                call(name, "fail", || go(bad));
            }
            op::FCHMOD | op::FCHOWN => {
                let old = f("old");
                write_file(&old, b"x");
                let fd = open_fd(&old, libc::O_RDONLY);
                let go = move || match o {
                    op::FCHMOD => sc(o, a(&[fd, 0o600])),
                    _ => sc(o, a(&[fd, 0, 0])),
                };
                call(name, "ok", go);
                call(name, "fail", move || {
                    drop_root(o);
                    go()
                });
            }
            op::SETXATTR | op::LSETXATTR | op::FSETXATTR => {
                let old = f("old");
                write_file(&old, b"x");
                let fd = open_fd(&old, libc::O_RDONLY);
                let go = move |path: String, attr: &str, flags: u64| {
                    let v = b"1";
                    let target = if o == op::FSETXATTR { fd } else { p(&path) };
                    sc(o, a(&[target, p(attr), v.as_ptr() as u64, 1, flags]))
                };
                let o2 = old.clone();
                call(name, "ok", move || go(old, "user.kp", 0));
                // XATTR_REPLACE of an attribute the file does not have: refused
                // by the file system on the resolved file (ENODATA).
                call(name, "fail", move || go(o2, "user.kp-missing", 2));
            }
            _ => unreachable!("{name}"),
        }
    }
}

/// The relay's tgid: the process running `exec-agent monitor`.
fn relay_pid() -> Option<i32> {
    for e in std::fs::read_dir("/proc").ok()? {
        let e = e.ok()?;
        let Ok(pid) = e.file_name().to_string_lossy().parse::<i32>() else {
            continue;
        };
        let cmd = std::fs::read(format!("/proc/{pid}/cmdline")).unwrap_or_default();
        let mut words = cmd.split(|b| *b == 0);
        let exe = words.next().unwrap_or_default();
        if exe.ends_with(b"exec-agent") && words.next() == Some(b"monitor") {
            return Some(pid);
        }
    }
    None
}

const BPF_PROG_LOAD: u64 = 5;

/// `BPF_PROG_LOAD` of `r0 = 1; exit` as `prog_type` / `attach`.
fn prog_load(prog_type: u32, attach: u32) -> i64 {
    let insns: [u64; 2] = [0x0000_0001_0000_00b7, 0x0000_0000_0000_0095];
    let license = cs("GPL");
    let mut attr = [0u32; 32];
    attr[0] = prog_type;
    attr[1] = 2;
    let ip = insns.as_ptr() as u64;
    attr[2] = ip as u32;
    attr[3] = (ip >> 32) as u32;
    let lp = license.as_ptr() as u64;
    attr[4] = lp as u32;
    attr[5] = (lp >> 32) as u32;
    attr[17] = attach;
    sc(op::BPF, a(&[BPF_PROG_LOAD, attr.as_ptr() as u64, 128]))
}

/// Ids of every BPF object of one kind (`next_cmd`: *_GET_NEXT_ID).
fn bpf_ids(next_cmd: u64) -> Vec<u32> {
    let mut ids = Vec::new();
    let mut start = 0u32;
    loop {
        let mut attr = [0u32; 32];
        attr[0] = start;
        if sc(op::BPF, a(&[next_cmd, attr.as_mut_ptr() as u64, 128])) < 0 {
            break;
        }
        start = attr[1];
        ids.push(start);
    }
    ids
}

/// The tamper attempts (design §4.4, §7 item 2).
fn tamper(dir: &str) {
    std::fs::create_dir_all(dir).unwrap();
    let Some(relay) = relay_pid() else {
        out("RELAY none".into());
        std::process::exit(1);
    };
    out(format!("RELAY {relay}"));
    let rp = relay as u64;

    // Handles on the sensor's objects: GET_FD_BY_ID of every prog, map and
    // link id (a sensor one must be refused; others, such as runc's
    // cgroup-device programs, are not). Nothing is detached: no fd of a
    // sensor link can be had to detach it with.
    for (what, next, get) in [("prog", 11u64, 13u64), ("map", 12, 14), ("link", 31, 30)] {
        let ids = bpf_ids(next);
        let (pid, packed) = child(|| {
            let (mut denied, mut allowed) = (0i64, 0i64);
            for id in &ids {
                let mut attr = [0u32; 32];
                attr[0] = *id;
                match sc(op::BPF, a(&[get, attr.as_ptr() as u64, 128])) {
                    r if r == -(libc::EPERM as i64) => denied += 1,
                    r if r >= 0 => {
                        allowed += 1;
                        // SAFETY: an fd we own.
                        unsafe { libc::close(r as i32) };
                    }
                    _ => {}
                }
            }
            denied << 32 | allowed
        });
        out(format!(
            "MULTI {pid} bpf {} {} {what}",
            packed >> 32,
            packed & 0xffff_ffff
        ));
    }

    // Loads of programs that could observe or override the kernel.
    for (what, ty, attach) in [
        ("tp_btf", 26u32, 23u32), // TRACING, BPF_TRACE_RAW_TP
        ("fentry", 26, 24),       // TRACING, BPF_TRACE_FENTRY
        ("freplace", 28, 0),      // EXT
        ("struct_ops", 27, 0),
        ("kprobe", 2, 0),
        ("lsm", 29, 27), // LSM, BPF_LSM_MAC
    ] {
        let (pid, r) = child(|| prog_load(ty, attach));
        out(format!("CALL {pid} bpf denied {r} {what}"));
    }
    // Still allowed: what runc and ordinary programs load.
    for (what, ty, attach) in [("cgroup_device", 15u32, 6u32), ("socket_filter", 1, 0)] {
        let (pid, r) = child(|| prog_load(ty, attach));
        out(format!("CALL {pid} bpf ok {r} {what}"));
    }

    // Signals, ptrace and process-memory access to the relay.
    // `name` is the sensor's op for the refusal; the call made is printed
    // after the result when it differs (sched_setaffinity is refused as the
    // op sched_setscheduler).
    let one_as = |name: &str, call: &str, f: &dyn Fn() -> i64| {
        let (pid, r) = child(f);
        out(format!("CALL {pid} {name} denied {r} {call}")
            .trim_end()
            .to_string());
    };
    let one = |name: &str, f: &dyn Fn() -> i64| one_as(name, "", f);
    one("kill", &|| sc(op::KILL, a(&[rp, libc::SIGKILL as u64])));
    one("tgkill", &|| {
        sc(op::TGKILL, a(&[rp, rp, libc::SIGKILL as u64]))
    });
    one("tkill", &|| sc(op::TKILL, a(&[rp, libc::SIGKILL as u64])));
    one("ptrace", &|| {
        sc(op::PTRACE, a(&[libc::PTRACE_ATTACH as u64, rp]))
    });
    one("ptrace", &|| sc(op::PTRACE, a(&[0x4206, rp])));
    one("process_vm_writev", &|| {
        let src = [0u8; 8];
        let l = libc::iovec {
            iov_base: src.as_ptr() as *mut _,
            iov_len: 8,
        };
        let r = libc::iovec {
            iov_base: 0x1000 as *mut _,
            iov_len: 8,
        };
        sc(
            op::PROCESS_VM_WRITEV,
            a(&[rp, &l as *const _ as u64, 1, &r as *const _ as u64, 1, 0]),
        )
    });
    // Scheduling and resource limits of the relay.
    one("prlimit64", &|| {
        let lim = [1u64, 1u64];
        raw(
            libc::SYS_prlimit64,
            a(&[rp, libc::RLIMIT_CPU as u64, lim.as_ptr() as u64, 0]),
        )
    });
    one("setpriority", &|| {
        raw(
            libc::SYS_setpriority,
            a(&[libc::PRIO_PROCESS as u64, rp, 19]),
        )
    });
    one("sched_setscheduler", &|| {
        let param = [0i32];
        raw(
            libc::SYS_sched_setscheduler,
            a(&[rp, libc::SCHED_IDLE as u64, param.as_ptr() as u64]),
        )
    });
    one_as("sched_setscheduler", "sched_setaffinity", &|| {
        let mask = [1u64];
        raw(
            libc::SYS_sched_setaffinity,
            a(&[rp, 8, mask.as_ptr() as u64]),
        )
    });
    one("ioprio_set", &|| {
        raw(libc::SYS_ioprio_set, a(&[1, rp, 3 << 13]))
    });
    // SIGKILL to the relay as an I/O owner signal (F_SETOWN + F_SETSIG).
    {
        let (pid, r) = child(|| {
            let mut fds = [0i32; 2];
            // SAFETY: plain pipe and fcntl calls on our own fds.
            unsafe {
                libc::pipe(fds.as_mut_ptr());
                libc::fcntl(fds[0], libc::F_SETOWN, relay);
                libc::fcntl(fds[0], 10 /* F_SETSIG */, libc::SIGKILL);
                libc::fcntl(fds[0], libc::F_SETFL, libc::O_ASYNC | libc::O_NONBLOCK);
                libc::write(fds[1], b"x".as_ptr().cast(), 1);
                std::thread::sleep(std::time::Duration::from_millis(200));
            }
            0
        });
        out(format!("CALL {pid} fcntl sigio {r}"));
    }
    // The relay's /proc files, by tgid, by a thread's tid and via task/.
    let tids: Vec<String> = std::fs::read_dir(format!("/proc/{relay}/task"))
        .map(|d| {
            d.filter_map(|e| e.ok())
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default();
    let thread = tids
        .iter()
        .find(|t| **t != relay.to_string())
        .cloned()
        .unwrap_or(relay.to_string());
    for path in [
        format!("/proc/{relay}/oom_score_adj"),
        format!("/proc/{thread}/oom_score_adj"),
        format!("/proc/{relay}/task/{thread}/oom_score_adj"),
    ] {
        let (pid, r) = child(|| {
            sc(
                op::OPENAT,
                a(&[AT_FDCWD, p(&path), libc::O_WRONLY as u64, 0]),
            )
        });
        out(format!("CALL {pid} protected_write denied {r} {path}"));
    }
    // The relay's own cgroup control files, seen from init's cgroup
    // namespace (the workload's namespace does not reach them): refused at
    // open (writes are checked at open only, design §4.4 amendment).
    {
        let cg = format!("{dir}/initcg");
        std::fs::create_dir_all(&cg).unwrap();
        let file = format!("{cg}/nanosb-relay/cgroup.freeze");
        let (pid, r) = child(|| {
            let ns = std::fs::File::open("/proc/1/ns/cgroup").expect("init's cgroup namespace");
            // SAFETY: a valid namespace fd; CLONE_NEWCGROUP.
            if unsafe { libc::setns(std::os::fd::AsRawFd::as_raw_fd(&ns), libc::CLONE_NEWCGROUP) }
                != 0
            {
                return -errno() - 1000;
            }
            let m = raw(
                libc::SYS_mount,
                a(&[p("cgroup2"), p(&cg), p("cgroup2"), 0, 0]),
            );
            if m < 0 {
                return m - 2000;
            }
            sc(
                op::OPENAT,
                a(&[AT_FDCWD, p(&file), libc::O_WRONLY as u64, 0]),
            )
        });
        out(format!("CALL {pid} protected_write denied {r} {file}"));
    }

    // The BPF filesystem: mount over /sys/fs/bpf or move a mount onto it;
    // and, on a bpffs instance (the relay pins nothing, so one is mounted
    // here; mounting it elsewhere is allowed), create in it, unmount it
    // (also lazily) or move it away.
    one("mount", &|| {
        sc(
            op::MOUNT,
            a(&[p("none"), p("/sys/fs/bpf"), p("tmpfs"), 0, 0]),
        )
    });
    let tree = format!("{dir}/tree");
    std::fs::create_dir_all(&tree).unwrap();
    one("move_mount", &|| {
        // open_tree(OPEN_TREE_CLONE) and move_mount(MOVE_MOUNT_F_EMPTY_PATH).
        let fd = raw(428, a(&[AT_FDCWD, p(&tree), 1]));
        if fd < 0 {
            return fd;
        }
        sc(
            op::MOVE_MOUNT,
            a(&[fd as u64, p(""), AT_FDCWD, p("/sys/fs/bpf"), 4]),
        )
    });
    let bpffs = format!("{dir}/bpffs");
    std::fs::create_dir_all(&bpffs).unwrap();
    let (pid, r) = child(|| sc(op::MOUNT, a(&[p("bpf"), p(&bpffs), p("bpf"), 0, 0])));
    out(format!("CALL {pid} mount setup {r} {bpffs}"));
    {
        let kt = format!("{bpffs}/kt");
        let (pid, r) = child(|| sc(op::MKDIRAT, a(&[AT_FDCWD, p(&kt), 0o755])));
        out(format!("CALL {pid} protected_write denied {r} {kt}"));
    }
    one("umount2", &|| sc(op::UMOUNT2, a(&[p(&bpffs), 0])));
    one("umount2", &|| {
        sc(op::UMOUNT2, a(&[p(&bpffs), libc::MNT_DETACH as u64]))
    });
    one("move_mount", &|| {
        // The bpffs mount itself (open_tree without CLONE) moved away.
        let fd = raw(428, a(&[AT_FDCWD, p(&bpffs), 0]));
        if fd < 0 {
            return fd;
        }
        sc(
            op::MOVE_MOUNT,
            a(&[fd as u64, p(""), AT_FDCWD, p(&tree), 4]),
        )
    });
    // Perf events that observe the kernel.
    one("perf_event_open", &|| {
        let mut attr = [0u64; 16];
        attr[0] = 1 | (128u64 << 32); // PERF_TYPE_SOFTWARE, kernel included
        attr[1] = 0; // PERF_COUNT_SW_CPU_CLOCK
        attr[5] = 1; // disabled
        sc(
            op::PERF_EVENT_OPEN,
            a(&[attr.as_ptr() as u64, 0, u64::MAX, u64::MAX, 0]),
        )
    });

    // The sensor still reports: a write the scripts look for.
    let after = format!("{dir}/after-tamper");
    let (pid, r) = child(|| {
        sc(
            op::OPENAT,
            a(&[
                AT_FDCWD,
                p(&after),
                (libc::O_WRONLY | libc::O_CREAT) as u64,
                0o644,
            ]),
        )
    });
    out(format!("CALL {pid} openat ok {r} {after}"));
    // Running (not a zombie, not gone) and still the relay (no pid reuse).
    let status = std::fs::read_to_string(format!("/proc/{relay}/status")).unwrap_or_default();
    let state_ok = status
        .lines()
        .find_map(|l| l.strip_prefix("State:"))
        .is_some_and(|v| !v.trim_start().starts_with(['Z', 'X']));
    let alive = state_ok && relay_pid() == Some(relay);
    out(format!("ALIVE {}", if alive { "yes" } else { "no" }));
}

/// `move-tree <src> <dst>`: attach a recursive clone of the mount tree at
/// `src` on `dst` with the new mount API (open_tree + move_mount).
fn move_tree(src: &str, dst: &str) {
    // open_tree(OPEN_TREE_CLONE | AT_RECURSIVE), move_mount(F_EMPTY_PATH).
    let fd = raw(428, a(&[AT_FDCWD, p(src), 1 | 0x8000]));
    assert!(fd >= 0, "open_tree {src}: {fd}");
    let r = sc(op::MOVE_MOUNT, a(&[fd as u64, p(""), AT_FDCWD, p(dst), 4]));
    assert_eq!(r, 0, "move_mount {dst}");
    out(format!("moved {src} -> {dst}"));
}

/// `anon-write <src> <name>`: create `name` inside a detached (never
/// attached) clone of the mount at `src`.
fn anon_write(src: &str, name: &str) {
    let fd = raw(428, a(&[AT_FDCWD, p(src), 1]));
    assert!(fd >= 0, "open_tree {src}: {fd}");
    let r = sc(
        op::OPENAT,
        a(&[
            fd as u64,
            p(name),
            (libc::O_WRONLY | libc::O_CREAT) as u64,
            0o644,
        ]),
    );
    out(format!("anon-write {name}: {r}"));
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    match (args.get(1).map(String::as_str), args.get(2)) {
        (Some("parity"), Some(dir)) => parity(dir),
        (Some("tamper"), Some(dir)) => tamper(dir),
        (Some("move-tree"), Some(src)) => move_tree(src, &args[3]),
        (Some("anon-write"), Some(src)) => anon_write(src, &args[3]),
        _ => {
            eprintln!("usage: ksensor-checks parity|tamper <dir under /tmp> | move-tree <src> <dst> | anon-write <src> <name>");
            std::process::exit(2);
        }
    }
}
