//! vsock peer admission (epic #288, TTY-9 #297).
//!
//! The pinned libkrunfw enables `CONFIG_VSOCKETS_LOOPBACK`, so any process
//! inside the guest can connect to the exec agent's vsock port over the
//! loopback CID (1) and run commands as the agent's user. libkrun marks every
//! host-bridged connection with the host CID, so only that peer is accepted.

/// CID of the host (`VMADDR_CID_HOST`), as libkrun reports bridged peers.
pub const HOST_CID: u32 = 2;

/// Whether a vsock peer with `cid` may talk to the exec agent.
pub fn is_host_peer(cid: u32) -> bool {
    cid == HOST_CID
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_cid_is_accepted() {
        assert!(is_host_peer(2));
    }

    #[test]
    fn local_and_guest_cids_are_rejected() {
        // 0 = hypervisor, 1 = local/loopback, 3+ = guests, u32::MAX = ANY.
        for cid in [0, 1, 3, 4, u32::MAX] {
            assert!(!is_host_peer(cid), "cid {cid}");
        }
    }
}
