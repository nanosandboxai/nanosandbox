//! Sidecar tests.
//!
//! `fake_api_*` run everywhere against an in-process fake of gvproxy's API.
//! `live_*` start the real gvproxy and need `NANOSB_GVPROXY` = path to the
//! gvproxy executable (skipped with a message otherwise).

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use nanosb_win_net::{ApiClient, Error, Gvproxy, GvproxyConfig, Protocol, Scope};

#[cfg(unix)]
use std::os::unix::net::UnixListener;
#[cfg(windows)]
use uds_windows::UnixListener;

/// Serve `n` HTTP requests on `path`, recording each and replying `reply`
/// (status line, headers, blank line, body) with a `Content-Length`, as
/// gvproxy's Go HTTP server does for its short replies.
fn fake_api(path: &Path, n: usize, reply: &'static str) -> Arc<Mutex<Vec<String>>> {
    let (head, body) = reply
        .split_once("\r\n\r\n")
        .expect("reply has a header end");
    let reply = format!("{head}\r\nContent-Length: {}\r\n\r\n{body}", body.len());
    let listener = UnixListener::bind(path).unwrap();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let s2 = seen.clone();
    std::thread::spawn(move || {
        for _ in 0..n {
            let (mut c, _) = listener.accept().unwrap();
            let mut buf = Vec::new();
            let mut chunk = [0u8; 4096];
            // Read the header, then Content-Length bytes of body.
            loop {
                let k = c.read(&mut chunk).unwrap();
                buf.extend_from_slice(&chunk[..k]);
                if let Some(end) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                    let head = String::from_utf8_lossy(&buf[..end]).to_string();
                    let len: usize = head
                        .lines()
                        .find_map(|l| l.strip_prefix("Content-Length: "))
                        .map(|v| v.parse().unwrap())
                        .unwrap_or(0);
                    while buf.len() < end + 4 + len {
                        let k = c.read(&mut chunk).unwrap();
                        buf.extend_from_slice(&chunk[..k]);
                    }
                    break;
                }
                if k == 0 {
                    break;
                }
            }
            s2.lock()
                .unwrap()
                .push(String::from_utf8_lossy(&buf).to_string());
            c.write_all(reply.as_bytes()).unwrap();
        }
    });
    seen
}

#[test]
fn fake_api_expose_unexpose_list() {
    let d = tempfile::tempdir().unwrap();
    let sock = d.path().join("api.sock");
    let seen = fake_api(
        &sock,
        3,
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n\r\n[{\"local\":\"127.0.0.1:18080\",\"remote\":\"192.168.127.2:80\",\"protocol\":\"tcp\"}]\n",
    );
    let api = ApiClient::new(&sock);
    let host: SocketAddr = "127.0.0.1:18080".parse().unwrap();
    api.expose(host, 80, Protocol::Tcp).unwrap();
    api.unexpose(host, Protocol::Tcp).unwrap();
    let list = api.forwards().unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].remote, "192.168.127.2:80");
    let seen = seen.lock().unwrap();
    assert!(seen[0].starts_with("POST /services/forwarder/expose HTTP/1.0\r\n"));
    assert!(seen[0]
        .ends_with(r#"{"local":"127.0.0.1:18080","remote":"192.168.127.2:80","protocol":"tcp"}"#));
    assert!(seen[1].starts_with("POST /services/forwarder/unexpose "));
    assert!(seen[1].ends_with(r#"{"local":"127.0.0.1:18080","protocol":"tcp"}"#));
    assert!(seen[2].starts_with("GET /services/forwarder/all "));
}

#[test]
fn fake_api_error_is_typed() {
    let d = tempfile::tempdir().unwrap();
    let sock = d.path().join("api.sock");
    let _seen = fake_api(
        &sock,
        1,
        "HTTP/1.1 500 Internal Server Error\r\n\r\nport busy\n",
    );
    let e = ApiClient::new(&sock)
        .expose("127.0.0.1:1".parse().unwrap(), 2, Protocol::Tcp)
        .unwrap_err();
    match e {
        Error::Api { op, status, body } => {
            assert_eq!((op, status, body.as_str()), ("expose", 500, "port busy"));
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn non_loopback_publish_is_refused_before_any_io() {
    // No server at this path: the check must fail first.
    let api = ApiClient::new("/nonexistent/api.sock");
    for addr in ["0.0.0.0:8080", "10.0.0.5:8080"] {
        let e = api
            .expose(addr.parse().unwrap(), 80, Protocol::Tcp)
            .unwrap_err();
        assert!(matches!(e, Error::NotLoopback(_)), "{addr}: {e:?}");
    }
}

fn gvproxy_exe() -> Option<PathBuf> {
    match std::env::var_os("NANOSB_GVPROXY") {
        Some(p) if !p.is_empty() => Some(PathBuf::from(p)),
        _ => {
            eprintln!("SKIP live gvproxy test: NANOSB_GVPROXY is not set");
            None
        }
    }
}

fn connects(addr: SocketAddr) -> bool {
    TcpStream::connect_timeout(&addr, Duration::from_secs(2)).is_ok()
}

/// A non-loopback IPv4 address of this host, if it has one.
fn lan_ip() -> Option<std::net::IpAddr> {
    let s = std::net::UdpSocket::bind("0.0.0.0:0").ok()?;
    s.connect("192.0.2.1:9").ok()?; // TEST-NET-1: no packet is sent
    let ip = s.local_addr().ok()?.ip();
    (!ip.is_loopback() && !ip.is_unspecified()).then_some(ip)
}

#[test]
fn live_gvproxy_lifecycle_and_loopback_only_forwards() {
    let Some(exe) = gvproxy_exe() else { return };
    let d = tempfile::tempdir().unwrap();
    let gv = Gvproxy::start(&GvproxyConfig::new(&exe, d.path())).unwrap();
    assert!(gv.vm_link().exists(), "VM link socket missing");
    assert!(
        gv.forwards().unwrap().is_empty(),
        "no default forwards (ssh disabled)"
    );

    let host = gv.expose(0, 8080, Protocol::Tcp).unwrap();
    assert!(host.ip().is_loopback());
    let list = gv.forwards().unwrap();
    assert_eq!(list.len(), 1, "{list:?}");
    assert_eq!(list[0].local, host.to_string());
    assert_eq!(list[0].remote, "192.168.127.2:8080");
    assert!(connects(host), "gvproxy does not listen on {host}");
    if let Some(ip) = lan_ip() {
        let lan = SocketAddr::new(ip, host.port());
        assert!(
            !connects(lan),
            "forward is reachable on the LAN address {lan}"
        );
        eprintln!("checked: not reachable on {lan}");
    }

    gv.unexpose(host, Protocol::Tcp).unwrap();
    assert!(gv.forwards().unwrap().is_empty());
    let t = Instant::now();
    while connects(host) && t.elapsed() < Duration::from_secs(5) {
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(!connects(host), "still listening after unexpose");

    let pid = gv.pid();
    gv.stop().unwrap();
    assert!(
        !process_alive(pid),
        "gvproxy {pid} still running after stop"
    );
}

/// The gvproxy we ship carries the outbound-policy patch: every scope's flags
/// are accepted and gvproxy serves its API. An unpatched gvproxy exits on the
/// unknown flags, so this fails against it.
#[test]
fn live_gvproxy_accepts_every_scope() {
    let Some(exe) = gvproxy_exe() else { return };
    for scope in [
        Scope::Any,
        Scope::Public,
        Scope::Private,
        Scope::Group,
        Scope::None,
    ] {
        let d = tempfile::tempdir().unwrap();
        let mut cfg = GvproxyConfig::new(&exe, d.path());
        cfg.scope = scope;
        let gv = Gvproxy::start(&cfg).unwrap_or_else(|e| panic!("{scope:?}: {e}"));
        assert!(
            gv.forwards().unwrap().is_empty(),
            "{scope:?}: API does not answer"
        );
        gv.stop().unwrap();
    }
}

/// Owner killed hard → gvproxy must die too (Job Object kill-on-close on
/// Windows). The owner is this test binary re-run as a child.
#[test]
fn live_gvproxy_dies_with_its_owner() {
    if std::env::var_os("NANOSB_NET_OWNER_CHILD").is_some() {
        // Child role: start gvproxy, report its pid, then wait to be killed.
        let exe = gvproxy_exe().unwrap();
        let dir = PathBuf::from(std::env::var_os("NANOSB_NET_OWNER_DIR").unwrap());
        let gv = Gvproxy::start(&GvproxyConfig::new(exe, &dir)).unwrap();
        std::fs::write(dir.join("gvproxy.pid"), gv.pid().to_string()).unwrap();
        std::thread::sleep(Duration::from_secs(120));
        return;
    }
    let Some(_) = gvproxy_exe() else { return };
    let d = tempfile::tempdir().unwrap();
    let mut owner = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "live_gvproxy_dies_with_its_owner", "--nocapture"])
        .env("NANOSB_NET_OWNER_CHILD", "1")
        .env("NANOSB_NET_OWNER_DIR", d.path())
        .spawn()
        .unwrap();
    let pidf = d.path().join("gvproxy.pid");
    let t = Instant::now();
    while !pidf.exists() {
        assert!(
            t.elapsed() < Duration::from_secs(30),
            "owner never started gvproxy"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    std::thread::sleep(Duration::from_millis(100));
    let pid: u32 = std::fs::read_to_string(&pidf)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    assert!(process_alive(pid));
    owner.kill().unwrap(); // TerminateProcess / SIGKILL: no destructors run
    owner.wait().unwrap();
    let t = Instant::now();
    while process_alive(pid) && t.elapsed() < Duration::from_secs(10) {
        std::thread::sleep(Duration::from_millis(50));
    }
    let alive = process_alive(pid);
    if alive {
        kill_pid(pid);
    }
    #[cfg(windows)]
    assert!(!alive, "gvproxy {pid} outlived its killed owner");
    #[cfg(not(windows))]
    eprintln!("non-Windows: no job object; orphan alive={alive} (informational)");
}

#[cfg(windows)]
fn process_alive(pid: u32) -> bool {
    use windows_sys::Win32::Foundation::{CloseHandle, WAIT_TIMEOUT};
    use windows_sys::Win32::System::Threading::{
        OpenProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE,
    };
    // SAFETY: plain Win32 calls; the handle is closed before returning.
    unsafe {
        let h = OpenProcess(PROCESS_SYNCHRONIZE, 0, pid);
        if h.is_null() {
            return false;
        }
        let r = WaitForSingleObject(h, 0);
        CloseHandle(h);
        r == WAIT_TIMEOUT
    }
}

#[cfg(windows)]
fn kill_pid(pid: u32) {
    let _ = std::process::Command::new("taskkill")
        .args(["/F", "/PID", &pid.to_string()])
        .output();
}

#[cfg(unix)]
fn process_alive(pid: u32) -> bool {
    std::process::Command::new("kill")
        .args(["-0", &pid.to_string()])
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

#[cfg(unix)]
fn kill_pid(pid: u32) {
    let _ = std::process::Command::new("kill")
        .args(["-9", &pid.to_string()])
        .status();
}
