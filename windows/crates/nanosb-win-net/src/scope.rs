//! Network scopes: where a sandbox's outbound traffic may go.
//!
//! gvproxy opens every outbound connection on the guest's behalf, so the
//! scope is enforced there, on the host, out of the guest's reach (patch
//! `windows/deps/gvproxy-patches/0001`). Destinations are checked after gvproxy's NAT,
//! so the host-loopback alias `192.168.127.254` counts as `127.0.0.1`.

/// Destinations that are not the public internet: host loopback, private
/// (RFC 1918), shared (CGNAT, RFC 6598), link-local and "this network"
/// IPv4 ranges, and their IPv6 counterparts.
pub const LOCAL_NETWORKS: &[&str] = &[
    "127.0.0.0/8",
    "10.0.0.0/8",
    "172.16.0.0/12",
    "192.168.0.0/16",
    "100.64.0.0/10",
    "169.254.0.0/16",
    "0.0.0.0/8",
    "::1/128",
    "fc00::/7",
    "fe80::/10",
];

/// Host loopback: services on the host's `127.0.0.1`, including ports other
/// sandboxes publish.
pub const HOST_LOOPBACK: &[&str] = &["127.0.0.0/8", "::1/128"];

/// Where a sandbox's outbound traffic may go.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Scope {
    /// Everything: the internet, the LAN and the host.
    #[default]
    Any,
    /// The internet only: no host loopback, no LAN.
    Public,
    /// The host and the LAN only: no internet.
    Private,
    /// The host's loopback only: host services and the ports other sandboxes
    /// publish. DNS answers only from the sandbox's zones.
    Group,
    /// Nothing. DNS answers only from the sandbox's zones.
    None,
}

impl Scope {
    /// The gvproxy flags that enforce this scope.
    pub fn gvproxy_args(self) -> Vec<String> {
        let mut a = Vec::new();
        let mut add = |flag: &str, cidrs: &[&str]| {
            for c in cidrs {
                a.push(flag.to_string());
                a.push((*c).to_string());
            }
        };
        match self {
            Scope::Any => {}
            Scope::Public => add("-outbound-deny", LOCAL_NETWORKS),
            Scope::Private => add("-outbound-allow", LOCAL_NETWORKS),
            Scope::Group => add("-outbound-allow", HOST_LOOPBACK),
            Scope::None => add("-outbound-deny", &["0.0.0.0/0", "::/0"]),
        }
        if matches!(self, Scope::Group | Scope::None) {
            a.push("-no-upstream-dns".to_string());
        }
        a
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pairs(a: &[String], flag: &str) -> Vec<String> {
        a.chunks(2)
            .filter(|c| c[0] == flag)
            .map(|c| c[1].clone())
            .collect()
    }

    #[test]
    fn any_adds_no_flags() {
        assert!(Scope::Any.gvproxy_args().is_empty());
        assert_eq!(Scope::default(), Scope::Any);
    }

    #[test]
    fn public_denies_every_local_network_and_keeps_dns() {
        let a = Scope::Public.gvproxy_args();
        assert_eq!(pairs(&a, "-outbound-deny"), LOCAL_NETWORKS);
        assert!(pairs(&a, "-outbound-allow").is_empty());
        assert!(!a.contains(&"-no-upstream-dns".to_string()));
    }

    #[test]
    fn private_allows_only_local_networks_and_keeps_dns() {
        let a = Scope::Private.gvproxy_args();
        assert_eq!(pairs(&a, "-outbound-allow"), LOCAL_NETWORKS);
        assert!(pairs(&a, "-outbound-deny").is_empty());
        assert!(!a.contains(&"-no-upstream-dns".to_string()));
    }

    #[test]
    fn group_allows_only_host_loopback_and_zone_dns() {
        let a = Scope::Group.gvproxy_args();
        assert_eq!(pairs(&a, "-outbound-allow"), HOST_LOOPBACK);
        assert_eq!(a.last().unwrap(), "-no-upstream-dns");
    }

    #[test]
    fn none_denies_everything_and_zone_dns() {
        let a = Scope::None.gvproxy_args();
        assert_eq!(pairs(&a, "-outbound-deny"), ["0.0.0.0/0", "::/0"]);
        assert_eq!(a.last().unwrap(), "-no-upstream-dns");
    }

    #[test]
    fn local_networks_cover_host_loopback() {
        for c in HOST_LOOPBACK {
            assert!(LOCAL_NETWORKS.contains(c));
        }
    }
}
