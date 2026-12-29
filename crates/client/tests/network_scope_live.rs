//! Where a sandbox's outbound traffic may go, on macOS (HVF) and Linux (KVM): every
//! `network.scope`, and `NANOSB_OUTBOUND_DENY` on top of one. gvproxy enforces it on the
//! host (docs/network-scope.md). `windows_network_live.rs` has the same for Windows.
//!
//!   (build and codesign `nanosb-runtime` as for `unix_disk_live`)
//!   NANOSB_RUNTIME_BIN=target/release/nanosb-runtime \
//!     cargo test -p nanosb-client --test network_scope_live -- --ignored --nocapture
//!
//! Needs libkrun + libkrunfw, a gvproxy of `runtime/scripts/build-gvproxy.sh`, the exec
//! agent and the internet: 1.1.1.1 and 1.0.0.1 must answer on ports 53 and 80. Everything
//! lies in a `NANOSB_HOME` of its own.
#![cfg(unix)]

use std::io::Write;
use std::net::{IpAddr, Ipv4Addr, TcpListener, UdpSocket};
use std::path::PathBuf;
use std::process::{Child, Command};
use std::time::{Duration, Instant};

use nanosb_client::protocol::NetworkSpec;
use nanosb_client::{SandboxBuilder, SandboxClient};

/// The address that `NANOSB_OUTBOUND_DENY` names. It is on the internet and answers.
const DENIED: &str = "1.0.0.1";

struct Host {
    daemon: Child,
    dir: PathBuf,
    client: SandboxClient,
}

impl Host {
    fn start(tag: &str, deny: Option<&str>) -> Host {
        // Short: the socket paths must fit a sockaddr_un.
        let dir = PathBuf::from(format!("/tmp/nsbn-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let socket = dir.join("helper.sock");
        let bin = std::env::var_os("NANOSB_RUNTIME_BIN").expect("NANOSB_RUNTIME_BIN");
        let mut daemon = Command::new(bin);
        daemon
            .env("NANOSB_HOME", &dir)
            .env_remove("NANOSB_OUTBOUND_DENY")
            .args(["serve", "--socket"])
            .arg(&socket);
        if let Some(deny) = deny {
            daemon.env("NANOSB_OUTBOUND_DENY", deny);
        }
        let daemon = daemon.spawn().expect("spawn nanosb-runtime");
        let deadline = Instant::now() + Duration::from_secs(15);
        let client = loop {
            match SandboxClient::connect(&socket) {
                Ok(c) => break c,
                Err(e) => assert!(Instant::now() < deadline, "helper never answered: {e}"),
            }
            std::thread::sleep(Duration::from_millis(50));
        };
        Host {
            daemon,
            dir,
            client,
        }
    }

    /// Which of `probes` get through from a sandbox with `scope`.
    fn reaches(&self, scope: &str, probes: &str) -> Vec<String> {
        let mut net = NetworkSpec {
            scope: Some(scope.into()),
            ..NetworkSpec::default()
        };
        net.dns_zones
            .insert("db.nanosb.test".into(), "10.1.2.3".into());
        let sb = self
            .client
            .create_with(
                SandboxBuilder::new(image())
                    .name(scope)
                    .memory_mb(512)
                    .network(net),
            )
            .unwrap_or_else(|e| panic!("create with scope {scope}: {e}"));
        let out = sb.exec("sh", &["-c", probes]).expect("exec");
        assert_eq!(out.exit_code, 0, "{scope}: {}\n{}", out.stdout, out.stderr);
        sb.stop(true).unwrap();
        sb.wait_until_stopped(Duration::from_secs(30)).unwrap();
        sb.remove(true).unwrap();
        out.stdout.lines().map(String::from).collect()
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        // Its sandboxes run on without it.
        for scope in ["any", "public", "private", "group", "none"] {
            let _ = self.client.sandbox(scope).stop(true);
        }
        let _ = self.daemon.kill();
        let _ = self.daemon.wait();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn image() -> String {
    std::env::var("NANOSB_TEST_IMAGE").unwrap_or("mirror.gcr.io/library/alpine:latest".into())
}

/// A host server that writes `reply` to every connection.
fn line_server(ip: Ipv4Addr, reply: &'static str) -> u16 {
    let listener = TcpListener::bind((ip, 0)).expect("bind");
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for mut c in listener.incoming().flatten() {
            let _ = c.write_all(reply.as_bytes());
        }
    });
    port
}

/// The host's own address in its network.
fn lan_ipv4() -> Ipv4Addr {
    let s = UdpSocket::bind("0.0.0.0:0").unwrap();
    s.connect("192.0.2.1:9").expect("a route");
    match s.local_addr().unwrap().ip() {
        IpAddr::V4(ip) if !ip.is_loopback() && !ip.is_unspecified() => ip,
        ip => panic!("the host has no LAN IPv4 address: {ip}"),
    }
}

#[test]
#[ignore = "boots microVMs"]
fn scopes_limit_where_a_sandbox_reaches() {
    let lan = lan_ipv4();
    let host_port = line_server(Ipv4Addr::LOCALHOST, "host-ok\n");
    let lan_port = line_server(lan, "lan-ok\n");
    let http = |ip: &str| {
        // busybox nc ends with its input, so that stays open for the answer.
        format!("(printf 'HEAD / HTTP/1.0\\r\\n\\r\\n'; sleep 4) | nc -w 8 {ip} 80 2>/dev/null | grep -q '^HTTP/'")
    };
    // Each prints its name only when it gets through.
    let probes = format!(
        "nc -w 5 192.168.127.254 {host_port} </dev/null 2>/dev/null | grep -q host-ok && echo HOST;\
         nc -w 5 {lan} {lan_port} </dev/null 2>/dev/null | grep -q lan-ok && echo LAN;\
         {} && echo INET_TCP;\
         {} && echo OTHER;\
         nslookup -timeout=3 -retry=1 example.com 1.1.1.1 2>/dev/null | grep -q 'Name:' && echo INET_UDP;\
         nslookup example.com 2>/dev/null | grep -q 'Name:' && echo DNS_UPSTREAM;\
         nslookup db.nanosb.test 2>/dev/null | grep -q 10.1.2.3 && echo DNS_ZONE;\
         true",
        http("1.1.1.1"),
        http(DENIED),
    );
    let all = "HOST LAN INET_TCP OTHER INET_UDP DNS_UPSTREAM DNS_ZONE";
    let mut wrong = Vec::new();
    let mut check = |h: &Host, what: &str, scope: &str, want: &str| {
        let got = h.reaches(scope, &probes).join(" ");
        eprintln!("{what} {scope}: reaches {got}");
        if got != want {
            wrong.push(format!("{what} {scope}: reaches {got}, want {want}"));
        }
    };

    let h = Host::start("s", None);
    check(&h, "scope", "any", all);
    let internet = "INET_TCP OTHER INET_UDP DNS_UPSTREAM DNS_ZONE";
    check(&h, "scope", "public", internet);
    check(&h, "scope", "private", "HOST LAN DNS_UPSTREAM DNS_ZONE");
    check(&h, "scope", "group", "HOST DNS_ZONE");
    check(&h, "scope", "none", "DNS_ZONE");
    drop(h);

    let h = Host::start("d", Some(&format!("{DENIED}/32")));
    check(&h, "denied", "any", &all.replace("OTHER ", ""));
    check(&h, "denied", "public", &internet.replace("OTHER ", ""));
    drop(h);
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}
