//! `proc.connect` (connect, bind, accept, UDP destinations): the LSM hooks
//! see the kernel's copy of the address; the syscall's `fexit` adds the
//! result (design §4.2).

use aya_ebpf::{macros::lsm, programs::LsmContext};
use ksensor_common::{flags, kern, kind_of, op, Sock, UNIX_PATH_LEN};

use crate::{
    kern::{arg, current_op, field, is_relay, rd},
    record::{pending, set_flag},
};

const AF_UNIX: u16 = 1;
const AF_INET: u16 = 2;
const AF_INET6: u16 = 10;

/// Fill `r`'s destination from a kernel `struct sockaddr` of `len` bytes.
#[inline(always)]
fn fill_addr(r: &mut Sock, addr: u64, len: u64) {
    if addr == 0 {
        r.hdr.flags |= flags::NO_ADDR;
        return;
    }
    let family: u16 = rd(addr);
    r.family = family;
    match family {
        AF_INET => {
            r.port = u16::from_be(rd(addr + 2));
            let a: [u8; 4] = rd(addr + 4);
            r.addr[..4].copy_from_slice(&a);
        }
        AF_INET6 => {
            r.port = u16::from_be(rd(addr + 2));
            r.addr = rd(addr + 8);
        }
        AF_UNIX => {
            let n = len.saturating_sub(2);
            let n = if n > UNIX_PATH_LEN as u64 {
                UNIX_PATH_LEN as u64
            } else {
                n
            };
            crate::kern::rd_bytes(&mut r.path, addr + 2);
            // Up to the first NUL (a filesystem path), or the given length
            // (an abstract name starts with NUL).
            let mut used = n as usize;
            if r.path[0] != 0 {
                let mut i = 0;
                while i < UNIX_PATH_LEN {
                    if i >= used {
                        break;
                    }
                    if r.path[i] == 0 {
                        used = i;
                        break;
                    }
                    i += 1;
                }
            }
            let used = if used > UNIX_PATH_LEN {
                UNIX_PATH_LEN
            } else {
                used
            };
            let mut j = used;
            while j < UNIX_PATH_LEN {
                r.path[j] = 0;
                j += 1;
            }
            r.path_len = used as u16;
        }
        _ => {}
    }
}

/// Start (or keep) the pending record for a socket call with an address.
#[inline(always)]
fn sock_call(want: &[u16], addr: u64, len: u64) {
    if is_relay() {
        return;
    }
    let o = current_op();
    if !want.contains(&o) {
        return;
    }
    let Some((p, fresh)) = pending(o) else {
        return;
    };
    if fresh {
        // SAFETY: a pending record of a socket kind.
        fill_addr(unsafe { &mut *(p as *mut Sock) }, addr, len);
    }
}

#[lsm(hook = "socket_connect")]
pub fn socket_connect(ctx: LsmContext) -> i32 {
    sock_call(
        &[op::CONNECT],
        arg(&ctx, kern::A_CONNECT_ADDR),
        arg(&ctx, kern::A_CONNECT_LEN) as u32 as u64,
    );
    0
}

#[lsm(hook = "socket_bind")]
pub fn socket_bind(ctx: LsmContext) -> i32 {
    sock_call(
        &[op::BIND],
        arg(&ctx, kern::A_BIND_ADDR),
        arg(&ctx, kern::A_BIND_LEN) as u32 as u64,
    );
    0
}

/// `sendto`/`sendmsg`/`sendmmsg` with a destination address. Returns at
/// once for the common case (no address: a connected socket, or `write`).
#[lsm(hook = "socket_sendmsg")]
pub fn socket_sendmsg(ctx: LsmContext) -> i32 {
    let msg = arg(&ctx, kern::A_SENDMSG_MSG);
    let name: u64 = field(msg, kern::MSGHDR_NAME);
    if name == 0 {
        return 0;
    }
    let len: u32 = field(msg, kern::MSGHDR_NAMELEN);
    sock_call(&[op::SENDTO, op::SENDMSG, op::SENDMMSG], name, len as u64);
    0
}

/// `accept`: the peer is known only after the call; the new socket is kept
/// in the record (in `addr`, under `NO_ADDR`) until the `fexit`.
#[lsm(hook = "socket_accept")]
pub fn socket_accept(ctx: LsmContext) -> i32 {
    if is_relay() {
        return 0;
    }
    let o = current_op();
    if o != op::ACCEPT && o != op::ACCEPT4 {
        return 0;
    }
    let Some((p, fresh)) = pending(o) else {
        return 0;
    };
    if fresh {
        set_flag(p, flags::NO_ADDR);
        let newsock = arg(&ctx, kern::A_ACCEPT_NEW);
        // SAFETY: a pending `Sock`.
        let r = unsafe { &mut *(p as *mut Sock) };
        r.addr[..8].copy_from_slice(&newsock.to_le_bytes());
    }
    0
}

/// At `accept`'s exit: the peer address of the new socket (success), or
/// no address (failure).
///
/// # Safety
/// `r` is the pending record of an accept.
#[inline(always)]
pub unsafe fn accept_peer(r: *mut Sock, ret: i64) {
    let r = &mut *r;
    let mut b = [0u8; 8];
    b.copy_from_slice(&r.addr[..8]);
    let newsock = u64::from_le_bytes(b);
    r.addr = [0; 16];
    if ret < 0 || newsock == 0 {
        return;
    }
    let sk: u64 = field(newsock, kern::SOCKET_SK);
    if sk == 0 {
        return;
    }
    let family: u16 = field(sk, kern::SK_FAMILY);
    r.family = family;
    match family {
        AF_INET => {
            let a: [u8; 4] = field(sk, kern::SK_DADDR);
            r.addr[..4].copy_from_slice(&a);
            r.port = u16::from_be(field(sk, kern::SK_DPORT));
        }
        AF_INET6 if crate::kern::off(kern::SK_V6_DADDR) != u32::MAX as u64 => {
            r.addr = field(sk, kern::SK_V6_DADDR);
            r.port = u16::from_be(field(sk, kern::SK_DPORT));
        }
        AF_UNIX => {}
        _ => return,
    }
    r.hdr.flags &= !flags::NO_ADDR;
}

const _: () = assert!(kind_of(op::SENDTO) == ksensor_common::kind::CONNECT);
