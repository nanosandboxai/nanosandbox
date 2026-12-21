//! `exec-agent relay LISTEN TARGET`: a TCP relay inside the guest.
//!
//! A host port forwarded by the network sidecar arrives at the guest's NIC
//! address, but a server bound to the guest's loopback (an OAuth callback
//! server such as Codex's listens on `127.0.0.1:<port>`) is not reachable
//! there. The host starts this relay over the exec channel to bridge
//! `LISTEN` (the NIC address) to `TARGET` (loopback). Used by Windows hosts.
//!
//! The relay detaches (fork + setsid), so the exec that started it returns
//! at once. If `LISTEN` is already taken (the server listens on all
//! addresses), nothing needs relaying and it exits 0.

use std::io;
use std::net::{SocketAddr, TcpListener, TcpStream};

/// Parse `LISTEN TARGET` socket addresses.
pub fn parse(args: &[String]) -> Result<(SocketAddr, SocketAddr), String> {
    match args {
        [listen, target] => {
            let l = listen
                .parse()
                .map_err(|_| format!("bad listen address {listen:?}"))?;
            let t = target
                .parse()
                .map_err(|_| format!("bad target address {target:?}"))?;
            Ok((l, t))
        }
        _ => Err("usage: exec-agent relay LISTEN TARGET".into()),
    }
}

fn pipe(mut from: TcpStream, mut to: TcpStream) {
    let _ = io::copy(&mut from, &mut to);
    let _ = to.shutdown(std::net::Shutdown::Write);
}

fn serve(listener: TcpListener, target: SocketAddr) -> ! {
    loop {
        let Ok((client, _)) = listener.accept() else {
            std::thread::sleep(std::time::Duration::from_millis(50));
            continue;
        };
        std::thread::spawn(move || {
            let Ok(server) = TcpStream::connect(target) else {
                return;
            };
            let (Ok(c2), Ok(s2)) = (client.try_clone(), server.try_clone()) else {
                return;
            };
            let up = std::thread::spawn(move || pipe(client, server));
            pipe(s2, c2);
            let _ = up.join();
        });
    }
}

/// Entry point. Exit codes: 0 relaying (or nothing to relay), 2 usage, 1 error.
#[cfg(target_os = "linux")]
pub fn main(args: &[String]) -> ! {
    let (listen, target) = match parse(args) {
        Ok(a) => a,
        Err(e) => {
            crate::diag(&format!("exec-agent relay: {e}"));
            std::process::exit(2)
        }
    };
    let listener = match TcpListener::bind(listen) {
        Ok(l) => l,
        Err(e) if e.kind() == io::ErrorKind::AddrInUse => {
            println!("relay: {listen} already served; nothing to relay");
            std::process::exit(0)
        }
        Err(e) => {
            crate::diag(&format!("exec-agent relay: bind {listen}: {e}"));
            std::process::exit(1)
        }
    };
    // Detach: the parent reports success once the port is bound.
    match unsafe { libc::fork() } {
        0 => {
            unsafe { libc::setsid() };
            serve(listener, target)
        }
        pid if pid < 0 => {
            crate::diag(&format!(
                "exec-agent relay: fork: {}",
                io::Error::last_os_error()
            ));
            std::process::exit(1)
        }
        _ => {
            println!("relay: {listen} -> {target}");
            std::process::exit(0)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_two_addresses() {
        let a: Vec<String> = vec!["192.168.127.2:1455".into(), "127.0.0.1:1455".into()];
        let (l, t) = parse(&a).unwrap();
        assert_eq!(l.port(), 1455);
        assert!(t.ip().is_loopback());
        assert!(parse(&a[..1]).is_err());
        assert!(parse(&["x".into(), "y".into()]).is_err());
    }

    #[test]
    fn relays_bytes_both_ways() {
        use std::io::{Read, Write};
        let backend = TcpListener::bind("127.0.0.1:0").unwrap();
        let target = backend.local_addr().unwrap();
        std::thread::spawn(move || {
            let (mut s, _) = backend.accept().unwrap();
            let mut b = [0u8; 4];
            s.read_exact(&mut b).unwrap();
            s.write_all(&b).unwrap();
        });
        let front = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = front.local_addr().unwrap();
        std::thread::spawn(move || serve(front, target));
        let mut c = TcpStream::connect(addr).unwrap();
        c.write_all(b"ping").unwrap();
        let mut b = [0u8; 4];
        c.read_exact(&mut b).unwrap();
        assert_eq!(&b, b"ping");
    }
}
