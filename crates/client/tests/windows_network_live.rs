//! Networking of a real WHP microVM (WIN-46), through the helper: the guest
//! reaches the internet over gvproxy, published TCP and UDP ports reach
//! guest servers, DNS zones and DNS servers apply, and a host port is
//! forwarded to a server bound to the guest's loopback (OAuth callbacks).
//!
//!   cargo build -p nanosb-cli --no-default-features --features runtime-host --bin nanosb --bin nanosb-runtime
//!   cargo test -p nanosb-client --test windows_network_live -- --ignored --nocapture
//!
//! Needs the WHP support files (`NANOSB_DEPS_DIR`), the exec agent and
//! internet access (image pull, `apk add socat`).
#![cfg(windows)]

#[path = "live_common/images.rs"]
mod images;

use std::io::{BufRead, BufReader, Write};
use std::net::{TcpStream, UdpSocket};
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::time::{Duration, Instant};

use nanosb_client::{SandboxBuilder, SandboxClient};
use nanosb_protocol::{NetworkSpec, PortPublish};

struct Daemon {
    child: Child,
    socket: PathBuf,
    dir: PathBuf,
}

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn runtime_bin() -> PathBuf {
    if let Some(p) = std::env::var_os("NANOSB_RUNTIME_BIN") {
        return PathBuf::from(p);
    }
    let exe = std::env::current_exe().unwrap();
    exe.ancestors()
        .skip(1)
        .map(|dir| dir.join("nanosb-runtime.exe"))
        .find(|p| p.exists())
        .unwrap_or_else(|| panic!("nanosb-runtime.exe not found above {}", exe.display()))
}

fn start_daemon(tag: &str) -> Daemon {
    let name = format!("nsb-net-{tag}-{}", std::process::id());
    start_daemon_in(std::env::temp_dir().join(name), &[])
}

/// The helper with its socket in `dir` (created here, removed with the
/// daemon) and `env` on top of this process's environment.
fn start_daemon_in(dir: PathBuf, env: &[(&str, &Path)]) -> Daemon {
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let socket = dir.join("helper.sock");
    let child = Command::new(runtime_bin())
        .arg("serve")
        .arg("--socket")
        .arg(&socket)
        .envs(env.iter().copied())
        .spawn()
        .expect("spawn nanosb-runtime");
    let deadline = Instant::now() + Duration::from_secs(15);
    while SandboxClient::connect(&socket).is_err() {
        assert!(Instant::now() < deadline, "helper never answered");
        std::thread::sleep(Duration::from_millis(100));
    }
    let d = Daemon { child, socket, dir };
    images::pull_once(&image(), |i| {
        SandboxClient::connect(&d.socket)?.image_pull(i, |_| ())
    });
    d
}

fn image() -> String {
    std::env::var("NANOSB_TEST_IMAGE").unwrap_or_else(|_| "library/alpine:latest".into())
}

fn sh(sb: &nanosb_client::Sandbox, script: &str) -> (i32, String, String) {
    let out = sb.exec("sh", &["-c", script]).expect("exec");
    (out.exit_code, out.stdout, out.stderr)
}

/// Retry `f` until it returns `Some` or `secs` pass (guest servers start
/// in the background).
fn retry<T>(secs: u64, mut f: impl FnMut() -> Option<T>) -> Option<T> {
    let deadline = Instant::now() + Duration::from_secs(secs);
    loop {
        if let Some(v) = f() {
            return Some(v);
        }
        if Instant::now() > deadline {
            return None;
        }
        std::thread::sleep(Duration::from_millis(500));
    }
}

fn tcp_line(port: u16) -> Option<String> {
    let mut s = TcpStream::connect(("127.0.0.1", port)).ok()?;
    s.set_read_timeout(Some(Duration::from_secs(5))).ok()?;
    let mut line = String::new();
    BufReader::new(&mut s).read_line(&mut line).ok()?;
    let line = line.trim().to_string();
    (!line.is_empty()).then_some(line)
}

#[test]
#[ignore = "boots WHP microVMs"]
fn publish_tcp_udp_dns_and_loopback_forward() {
    let d = start_daemon("pub");
    let client = SandboxClient::connect(&d.socket).unwrap();
    let pid = std::process::id();
    // Ports unlikely to be taken on the test machine.
    let (tcp_host, udp_host, oauth) = (
        20000 + (pid % 5000) as u16,
        26000 + (pid % 5000) as u16,
        32000 + (pid % 5000) as u16,
    );
    let mut net = NetworkSpec::default();
    net.publish.push(PortPublish {
        host_port: tcp_host,
        container_port: 8080,
        protocol: "tcp".into(),
        bind_address: Some("127.0.0.1".into()),
    });
    net.publish.push(PortPublish {
        host_port: udp_host,
        container_port: 5353,
        protocol: "udp".into(),
        bind_address: None,
    });
    net.dns_zones
        .insert("db.nanosb.test".into(), "10.1.2.3".into());
    let name = format!("wnet-{pid}");
    let sb = client
        .create_with(
            SandboxBuilder::new(image())
                .name(&name)
                .memory_mb(1024)
                .network(net),
        )
        .expect("create with publish");

    // gvproxy link: the guest has its address and reaches the internet.
    let (code, out, err) = sh(
        &sb,
        "ip -4 addr show eth0 && apk add -q socat && echo apk-ok",
    );
    assert_eq!(code, 0, "{out}\n{err}");
    assert!(out.contains("192.168.127.2"), "{out}");

    // DNS zone served by gvproxy: the name and the names below it.
    let (code, out, err) = sh(
        &sb,
        "nslookup db.nanosb.test 2>&1; nslookup api.db.nanosb.test 2>&1",
    );
    assert_eq!(code, 0, "{err}");
    assert_eq!(out.matches("10.1.2.3").count(), 2, "{out}");

    // Published TCP: a guest server on all addresses.
    let (code, _, err) = sh(
        &sb,
        "nohup socat TCP-LISTEN:8080,fork,reuseaddr SYSTEM:'echo tcp-ok' >/dev/null 2>&1 &",
    );
    assert_eq!(code, 0, "{err}");
    assert_eq!(retry(20, || tcp_line(tcp_host)).as_deref(), Some("tcp-ok"));

    // Published UDP: an echo server.
    let (code, _, err) = sh(
        &sb,
        "nohup socat UDP-LISTEN:5353,fork,reuseaddr EXEC:cat >/dev/null 2>&1 &",
    );
    assert_eq!(code, 0, "{err}");
    let udp = UdpSocket::bind("127.0.0.1:0").unwrap();
    udp.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
    let echoed = retry(20, || {
        udp.send_to(b"udp-ping", ("127.0.0.1", udp_host)).ok()?;
        let mut b = [0u8; 64];
        let (n, _) = udp.recv_from(&mut b).ok()?;
        Some(String::from_utf8_lossy(&b[..n]).to_string())
    });
    assert_eq!(echoed.as_deref(), Some("udp-ping"));

    // OAuth callback: a server bound to the guest's loopback only, reached
    // from the host's 127.0.0.1 through the supervisor's expose_port.
    let (code, _, err) = sh(
        &sb,
        &format!(
            "nohup socat TCP-LISTEN:{oauth},bind=127.0.0.1,fork,reuseaddr SYSTEM:'echo callback-ok' >/dev/null 2>&1 &"
        ),
    );
    assert_eq!(code, 0, "{err}");
    let control = nanosb_client::sandbox_dir(&name).join("control.sock");
    let mut s = nanosb_platform::local::LocalStream::connect(&control).expect("control socket");
    writeln!(s, r#"{{"type":"expose_port","port":{oauth}}}"#).unwrap();
    let mut resp = String::new();
    BufReader::new(&mut s).read_line(&mut resp).ok();
    assert!(resp.contains(r#""type":"ok""#), "expose_port: {resp}");
    assert_eq!(
        retry(20, || tcp_line(oauth)).as_deref(),
        Some("callback-ok")
    );

    sb.stop(true).unwrap();
    sb.remove(true).unwrap();
}

#[test]
#[ignore = "boots WHP microVMs"]
fn dns_servers_override_the_gateway() {
    let d = start_daemon("dns");
    let client = SandboxClient::connect(&d.socket).unwrap();
    let net = NetworkSpec {
        dns: vec!["1.1.1.1".into(), "8.8.8.8".into()],
        ..NetworkSpec::default()
    };
    let sb = client
        .create_with(
            SandboxBuilder::new(image())
                .name(format!("wdns-{}", std::process::id()))
                .memory_mb(1024)
                .network(net),
        )
        .expect("create with dns");
    let (code, out, err) = sh(
        &sb,
        "cat /etc/resolv.conf; nslookup example.com 1.1.1.1 >/dev/null && echo resolved",
    );
    assert_eq!(code, 0, "{out}\n{err}");
    assert!(
        out.contains("nameserver 1.1.1.1\nnameserver 8.8.8.8"),
        "{out}"
    );
    assert!(!out.contains("192.168.127.1"), "{out}");
    assert!(out.contains("resolved"), "{out}");
    sb.stop(true).unwrap();
    sb.remove(true).unwrap();
}

/// A home path of 60 bytes for this process, not created yet: in the user's
/// profile, or at the root of its drive when the profile's path is too long
/// (a normal user may create folders in both). Not below `%TEMP%`, which has
/// no room for it on accounts with a long name.
fn home_of_60() -> PathBuf {
    let profile = nanosb_platform::sys::user_home();
    let root = profile.ancestors().last().unwrap().to_path_buf();
    let name = format!("nsb-long-{}-", std::process::id());
    let mut home = [profile, root]
        .map(|base| base.join(&name))
        .into_iter()
        .find(|home| home.as_os_str().len() <= 60)
        .expect("room for 60 bytes at the root of a drive");
    let missing = 60 - home.as_os_str().len();
    home.as_mut_os_string().push("h".repeat(missing));
    home
}

/// Windows takes socket paths of 107 bytes. With a home of 60 characters
/// gvproxy's would have 130 in the sandbox's own folder, and `exec.sock` has
/// 121 (a named pipe, which has no such limit).
#[test]
#[ignore = "boots WHP microVMs"]
fn a_long_home_still_has_a_network() {
    let home = home_of_60();
    // The new home has no exec agent: take the one of this machine's home.
    let agents = match std::env::var_os("NANOSB_GUEST_BIN_DIR") {
        Some(dir) => PathBuf::from(dir),
        None => {
            let own = nanosb_platform::sys::nanosb_home();
            let has_agent = |d: &PathBuf| d.join("exec-agent").is_file();
            [own.join("guest-bin"), own.join("bin")]
                .into_iter()
                .find(has_agent)
                .unwrap_or_else(|| home.join("guest-bin"))
        }
    };
    let d = start_daemon_in(
        home.clone(),
        &[("NANOSB_HOME", &home), ("NANOSB_GUEST_BIN_DIR", &agents)],
    );
    let client = SandboxClient::connect(&d.socket).unwrap();
    let name = format!("{:n<40}", format!("wlong-{}-", std::process::id()));
    let sb = client
        .create_with(SandboxBuilder::new(image()).name(&name).memory_mb(1024))
        .expect("create in a long home");
    let (code, out, err) = sh(&sb, "nslookup example.com && echo resolved");
    assert_eq!(code, 0, "{out}\n{err}");
    assert!(out.contains("resolved"), "{out}");

    // The sockets are in a short folder below %TEMP%, named after the
    // sandbox's bundle, and it goes with the sandbox.
    let bundles: Vec<String> = std::fs::read_dir(home.join("bundles"))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    let [id] = &bundles[..] else {
        panic!("one bundle expected: {bundles:?}");
    };
    let sockets = std::env::temp_dir().join(format!("nsb-{}", &id.replace('-', "")[..12]));
    assert!(sockets.is_dir(), "{} is missing", sockets.display());
    sb.stop(true).unwrap();
    sb.remove(true).unwrap();
    assert!(
        retry(20, || (!sockets.exists()).then_some(())).is_some(),
        "{} is left",
        sockets.display()
    );
}

/// A host server on `addr` that writes `reply` to every connection and
/// closes it.
fn line_server(addr: &str, reply: &'static str) -> Option<u16> {
    let l = std::net::TcpListener::bind(addr).ok()?;
    let port = l.local_addr().ok()?.port();
    std::thread::spawn(move || {
        for mut c in l.incoming().flatten() {
            let _ = c.write_all(reply.as_bytes());
        }
    });
    Some(port)
}

/// The host's first non-loopback IPv4 address (the LAN address).
fn lan_ipv4() -> Option<std::net::Ipv4Addr> {
    let s = UdpSocket::bind("0.0.0.0:0").ok()?;
    s.connect("192.0.2.1:9").ok()?;
    match s.local_addr().ok()?.ip() {
        std::net::IpAddr::V4(ip) if !ip.is_loopback() && !ip.is_unspecified() => Some(ip),
        _ => None,
    }
}

/// Every network scope, enforced by gvproxy on the host: what the guest
/// reaches over TCP (host loopback, a LAN address, the internet), over UDP
/// (a public DNS server) and through the gateway's DNS (zones, other names).
#[test]
#[ignore = "boots WHP microVMs"]
fn scopes_limit_where_the_guest_reaches() {
    let d = start_daemon("scope");
    let client = SandboxClient::connect(&d.socket).unwrap();
    let host_port = line_server("127.0.0.1:0", "host-ok\n").expect("host server");
    let lan = lan_ipv4().expect("a LAN IPv4 address");
    let lan_port = line_server(&format!("{lan}:0"), "lan-ok\n").expect("LAN server");
    eprintln!("host server 127.0.0.1:{host_port}, LAN server {lan}:{lan_port}");

    // Each probe prints its marker only when it gets through. A blocked TCP
    // connection is reset at once; a blocked UDP query times out. busybox nc
    // quits when its input ends, so the HTTP probe keeps it open for the reply.
    let probes = format!(
        "nc -w 5 192.168.127.254 {host_port} </dev/null 2>/dev/null | grep -q host-ok && echo HOST;\
         nc -w 5 {lan} {lan_port} </dev/null 2>/dev/null | grep -q lan-ok && echo LAN;\
         (printf 'HEAD / HTTP/1.0\\r\\n\\r\\n'; sleep 4) | nc -w 8 1.1.1.1 80 2>/dev/null | grep -q '^HTTP/' && echo INET_TCP;\
         nslookup -timeout=3 -retry=1 example.com 1.1.1.1 2>/dev/null | grep -q 'Name:' && echo INET_UDP;\
         nslookup example.com 2>/dev/null | grep -q 'Name:' && echo DNS_UPSTREAM;\
         nslookup db.nanosb.test 2>/dev/null | grep -q 10.1.2.3 && echo DNS_ZONE;\
         true"
    );
    let all = [
        "HOST",
        "LAN",
        "INET_TCP",
        "INET_UDP",
        "DNS_UPSTREAM",
        "DNS_ZONE",
    ];
    let cases: [(&str, &[&str]); 5] = [
        ("any", &all),
        (
            "public",
            &["INET_TCP", "INET_UDP", "DNS_UPSTREAM", "DNS_ZONE"],
        ),
        ("private", &["HOST", "LAN", "DNS_UPSTREAM", "DNS_ZONE"]),
        ("group", &["HOST", "DNS_ZONE"]),
        ("none", &["DNS_ZONE"]),
    ];
    let mut failures = Vec::new();
    for (scope, want) in cases {
        let mut net = NetworkSpec {
            scope: Some(scope.into()),
            ..NetworkSpec::default()
        };
        net.dns_zones
            .insert("db.nanosb.test".into(), "10.1.2.3".into());
        let sb = client
            .create_with(
                SandboxBuilder::new(image())
                    .name(format!("wscope-{scope}-{}", std::process::id()))
                    .memory_mb(512)
                    .network(net),
            )
            .unwrap_or_else(|e| panic!("create with scope {scope}: {e}"));
        let (code, out, err) = sh(&sb, &probes);
        assert_eq!(code, 0, "{scope}: {out}\n{err}");
        let got: Vec<&str> = all
            .iter()
            .copied()
            .filter(|m| out.lines().any(|l| l == *m))
            .collect();
        eprintln!("scope {scope}: reaches {got:?}");
        if got != want {
            failures.push(format!("scope {scope}: reaches {got:?}, want {want:?}"));
        }
        sb.stop(true).unwrap();
        sb.remove(true).unwrap();
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
