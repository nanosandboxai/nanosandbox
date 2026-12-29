//! Where a sandbox's outbound traffic may go ([`NetworkScope`]) on macOS and Linux,
//! as gvproxy enforces it: it opens every outbound connection on the guest's behalf,
//! on the host, out of the guest's reach. A destination is matched after gvproxy's
//! NAT and after DNS.
//!
//! Windows does the same in `nanosb_win_net`, which needs a newer Rust than the
//! other systems are built with. A test there holds the two to the same lists.

use crate::config::NetworkScope;

/// More prefixes that no sandbox may reach: CIDRs, separated by commas.
const DENY_ENV: &str = "NANOSB_OUTBOUND_DENY";

/// The host's loopback.
const HOST_LOOPBACK: &[&str] = &["127.0.0.0/8", "::1/128"];

/// The host and the networks around it: loopback, private (RFC 1918), shared
/// (RFC 6598), link-local and "this network", and what IPv6 has like them.
const LOCAL_NETWORKS: &[&str] = &[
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

/// What is not the internet either: benchmarking (RFC 2544), multicast, and reserved
/// with broadcast.
const SPECIAL_NETWORKS: &[&str] = &["198.18.0.0/15", "224.0.0.0/4", "240.0.0.0/4"];

/// The scope to enforce. A limited one without a network reaches nothing: the VM
/// would share the host's network then (TSI).
pub(super) fn effective(network: &crate::config::NetworkConfig) -> NetworkScope {
    match network.scope {
        NetworkScope::Any => NetworkScope::Any,
        _ if !network.enabled => NetworkScope::None,
        scope => scope,
    }
}

/// Whether the internet is out of reach, and with it every public DNS server.
pub(super) fn without_internet(scope: NetworkScope) -> bool {
    match scope {
        NetworkScope::Any | NetworkScope::Public => false,
        NetworkScope::Private | NetworkScope::Group | NetworkScope::None => true,
    }
}

/// gvproxy's arguments that enforce `scope` and [`DENY_ENV`]. None when nothing is
/// limited: such a gvproxy needs no support for them.
pub(super) fn gvproxy_args(scope: NetworkScope) -> Result<Vec<String>, String> {
    let denied = match std::env::var(DENY_ENV) {
        Ok(list) => prefixes(&list).map_err(|e| format!("{DENY_ENV}: {e}"))?,
        Err(std::env::VarError::NotPresent) => Vec::new(),
        Err(e) => return Err(format!("{DENY_ENV}: {e}")),
    };
    Ok(args_for(scope, denied))
}

fn args_for(scope: NetworkScope, denied: Vec<String>) -> Vec<String> {
    let mut args = Vec::new();
    let mut add = |flag: &str, prefixes: &[&str]| {
        for prefix in prefixes {
            args.extend([flag.to_string(), prefix.to_string()]);
        }
    };
    match scope {
        NetworkScope::Any => {}
        NetworkScope::Public => {
            add("-outbound-deny", LOCAL_NETWORKS);
            add("-outbound-deny", SPECIAL_NETWORKS);
        }
        NetworkScope::Private => add("-outbound-allow", LOCAL_NETWORKS),
        NetworkScope::Group => add("-outbound-allow", HOST_LOOPBACK),
        NetworkScope::None => add("-outbound-deny", &["0.0.0.0/0", "::/0"]),
    }
    for prefix in &denied {
        add("-outbound-deny", &[prefix]);
    }
    match scope {
        // The host's public addresses too, as they are when the guest connects.
        NetworkScope::Public => args.push("-outbound-deny-host".to_string()),
        // DNS answers only the sandbox's zones.
        NetworkScope::Group | NetworkScope::None => args.push("-no-upstream-dns".to_string()),
        NetworkScope::Any | NetworkScope::Private => {}
    }
    if !args.is_empty() {
        // The gateway offers the guest DNS and DHCP, and no more.
        args.push("-no-gateway-api".to_string());
    }
    args
}

/// The CIDR prefixes in `list`. Empty text has none; anything that is no prefix is
/// an error.
fn prefixes(list: &str) -> Result<Vec<String>, String> {
    if list.trim().is_empty() {
        return Ok(Vec::new());
    }
    list.split(',').map(|p| prefix(p.trim())).collect()
}

fn prefix(text: &str) -> Result<String, String> {
    let parsed = || {
        let (addr, bits) = text.split_once('/')?;
        let addr: std::net::IpAddr = addr.parse().ok()?;
        let most = match addr {
            std::net::IpAddr::V4(_) => 32,
            // gvproxy compares such an address as the IPv4 one it stands for.
            std::net::IpAddr::V6(a) if a.to_ipv4_mapped().is_some() => return None,
            std::net::IpAddr::V6(_) => 128,
        };
        let digits = bits.bytes().all(|b| b.is_ascii_digit());
        let bits: u8 = bits.parse().ok().filter(|b| digits && *b <= most)?;
        Some(format!("{addr}/{bits}"))
    };
    parsed().ok_or_else(|| format!("'{text}' is no CIDR prefix such as 203.0.113.0/24"))
}

/// Without a gvproxy the VM shares the host's network (TSI), which limits nothing.
pub(super) fn check_enforced(scope: NetworkScope, gvproxy: Option<&str>) -> Result<(), String> {
    if scope != NetworkScope::Any && gvproxy.is_none() {
        return Err("network.scope can't be enforced without gvproxy".to_string());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::NetworkConfig;

    fn values<'a>(args: &'a [String], flag: &str) -> Vec<&'a str> {
        let pairs = args.windows(2).filter(|w| w[0] == flag);
        pairs.map(|w| &*w[1]).collect()
    }

    #[test]
    fn any_needs_nothing_of_gvproxy() {
        assert!(args_for(NetworkScope::Any, Vec::new()).is_empty());
        if std::env::var_os(DENY_ENV).is_none() {
            assert!(gvproxy_args(NetworkScope::Any).unwrap().is_empty());
        }
        assert!(!without_internet(NetworkScope::Any) && !without_internet(NetworkScope::Public));
        assert!(without_internet(NetworkScope::Private));
        assert!(check_enforced(NetworkScope::Any, None).is_ok());
    }

    /// Both name the same networks.
    #[cfg(windows)]
    #[test]
    fn windows_has_the_same_lists() {
        assert_eq!(LOCAL_NETWORKS, nanosb_win_net::LOCAL_NETWORKS);
        assert_eq!(HOST_LOOPBACK, nanosb_win_net::HOST_LOOPBACK);
    }

    #[test]
    fn public_reaches_no_local_network() {
        let args = args_for(NetworkScope::Public, vec!["203.0.113.7/32".into()]);
        let denied = values(&args, "-outbound-deny");
        for prefix in [
            "127.0.0.0/8",
            "0.0.0.0/8",
            "10.0.0.0/8",
            "172.16.0.0/12",
            "192.168.0.0/16",
            "100.64.0.0/10",
            "169.254.0.0/16",
            "198.18.0.0/15",
            "224.0.0.0/4",
            "240.0.0.0/4",
            "203.0.113.7/32",
        ] {
            assert!(denied.contains(&prefix), "{prefix}: {args:?}");
        }
        assert!(args.contains(&"-outbound-deny-host".to_string()));
        assert!(args.contains(&"-no-gateway-api".to_string()));
        assert!(!args.contains(&"-no-upstream-dns".to_string()));
    }

    #[test]
    fn the_other_scopes_list_what_they_reach() {
        let args = args_for(NetworkScope::Private, Vec::new());
        let allowed = values(&args, "-outbound-allow");
        assert_eq!(allowed, LOCAL_NETWORKS);
        let args = args_for(NetworkScope::Group, Vec::new());
        let allowed = values(&args, "-outbound-allow");
        assert_eq!(allowed, HOST_LOOPBACK);
        assert!(args.contains(&"-no-upstream-dns".to_string()));
        let args = args_for(NetworkScope::None, Vec::new());
        assert_eq!(values(&args, "-outbound-deny"), ["0.0.0.0/0", "::/0"]);
        for scope in [NetworkScope::None, NetworkScope::Group] {
            assert!(check_enforced(scope, None).is_err());
            assert!(check_enforced(scope, Some("/x/vfkit.sock")).is_ok());
        }
    }

    #[test]
    fn the_operators_prefixes_hold_in_every_scope() {
        for scope in [
            NetworkScope::Any,
            NetworkScope::Private,
            NetworkScope::Group,
        ] {
            let args = args_for(scope, vec!["192.0.2.0/24".into()]);
            assert_eq!(values(&args, "-outbound-deny"), ["192.0.2.0/24"]);
        }
    }

    #[test]
    fn a_limited_scope_without_a_network_reaches_nothing() {
        let mut network = NetworkConfig::none();
        assert_eq!(effective(&network), NetworkScope::None);
        network.scope = NetworkScope::Public;
        assert_eq!(effective(&network), NetworkScope::None);
        network.enabled = true;
        assert_eq!(effective(&network), NetworkScope::Public);
        network.scope = NetworkScope::Any;
        network.enabled = false;
        assert_eq!(effective(&network), NetworkScope::Any);
    }

    #[test]
    fn a_list_of_prefixes_is_right_or_an_error() {
        assert_eq!(prefixes(" ").unwrap(), Vec::<String>::new());
        assert_eq!(
            prefixes("192.0.2.1/32, 10.0.0.0/8,2001:db8::/32").unwrap(),
            ["192.0.2.1/32", "10.0.0.0/8", "2001:db8::/32"]
        );
        for wrong in [
            "192.0.2.1",
            "10.0.0.0/33",
            "10.0.0/8",
            "10.0.0.0/8,",
            "10.0.0.0/8;192.0.2.0/24",
            "10.0.0.0/+8",
            "10.0.0.0/",
            "2001:db8::/129",
            "::ffff:10.0.0.0/104",
            "example.com/24",
        ] {
            let e = prefixes(wrong).expect_err(wrong);
            assert!(e.contains("is no CIDR prefix"), "{wrong}: {e}");
        }
    }
}
