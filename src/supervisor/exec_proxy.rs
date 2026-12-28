//! Supervisor-owned `exec.sock` (design §6.2).
//!
//! With activity monitoring on, libkrun's exec listener moves to a private
//! `exec-raw.sock`, and the supervisor accepts on `exec.sock` — the path and
//! wire protocol that the TUI, CLI, SDKs, node agent and shim use do not
//! change. Each connection is forwarded byte for byte in both directions by two
//! threads; a copy of every chunk goes to the exec tap first (a non-blocking
//! send), so the decoder sees causal order, and forwarding never waits on it.

use super::exec_tap::{peer_pid, Dir, ExecTap};
use std::io::{self, Read, Write};
use std::net::Shutdown;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Duration;
use tracing::{debug, warn};

const BUF: usize = 256 * 1024;
const ACCEPT_POLL: Duration = Duration::from_millis(20);
/// How often a client that ended its writing is looked for.
const CLIENT_LOOK: Duration = Duration::from_millis(100);

pub struct ExecProxy {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    public: PathBuf,
}

/// The private listener's path for a public `exec.sock`.
pub fn raw_path(public: &Path) -> PathBuf {
    public.with_file_name("exec-raw.sock")
}

impl ExecProxy {
    /// Binds `public` (0600) and forwards each connection to `raw`. `raw` may
    /// not exist yet: a client that connects before the VM listens is closed,
    /// and retries (the readiness probe already does).
    pub fn start(public: &Path, raw: &Path, tap: Option<ExecTap>) -> io::Result<Self> {
        let _ = std::fs::remove_file(public);
        let listener = UnixListener::bind(public)?;
        secure(public)?;
        listener.set_nonblocking(true)?;
        let stop = Arc::new(AtomicBool::new(false));
        let thread = {
            let stop = stop.clone();
            let raw = raw.to_path_buf();
            std::thread::Builder::new()
                .name("exec-proxy".into())
                .spawn(move || accept_loop(listener, raw, tap, stop))?
        };
        Ok(Self {
            stop,
            thread: Some(thread),
            public: public.to_path_buf(),
        })
    }

    /// Stops accepting. Open connections end when either side closes.
    pub fn stop(mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
        let _ = std::fs::remove_file(&self.public);
    }
}

impl Drop for ExecProxy {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn secure(path: &Path) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
}

fn accept_loop(listener: UnixListener, raw: PathBuf, tap: Option<ExecTap>, stop: Arc<AtomicBool>) {
    let next = AtomicU64::new(1);
    let mut raw_secured = false;
    while !stop.load(Ordering::SeqCst) {
        let client = match listener.accept() {
            Ok((c, _)) => c,
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                std::thread::sleep(ACCEPT_POLL);
                continue;
            }
            Err(e) => {
                warn!("exec proxy accept failed: {e}");
                std::thread::sleep(ACCEPT_POLL);
                continue;
            }
        };
        // libkrun creates the private socket with default permissions.
        if !raw_secured && raw.exists() {
            raw_secured = secure(&raw).is_ok();
        }
        let _ = client.set_nonblocking(false);
        let guest = match UnixStream::connect(&raw) {
            Ok(g) => g,
            Err(e) => {
                debug!("exec proxy: guest not reachable yet: {e}");
                continue; // dropping `client` closes it; the client retries
            }
        };
        let conn = next.fetch_add(1, Ordering::Relaxed);
        if let Some(t) = &tap {
            t.open(conn, peer_pid(&client));
        }
        if let Err(e) = spawn_pumps(conn, client, guest, tap.clone()) {
            warn!("exec proxy: could not start connection {conn}: {e}");
            if let Some(t) = &tap {
                t.close(conn);
            }
        }
    }
}

fn spawn_pumps(
    conn: u64,
    client: UnixStream,
    guest: UnixStream,
    tap: Option<ExecTap>,
) -> io::Result<()> {
    let left = Arc::new(AtomicU8::new(2));
    let ends = (left.clone(), client.try_clone()?, guest.try_clone()?);
    let (c_read, c_write) = (client.try_clone()?, client);
    let (g_read, g_write) = (guest.try_clone()?, guest);
    let done = {
        let left = left.clone();
        let tap = tap.clone();
        move || {
            if left.fetch_sub(1, Ordering::SeqCst) == 1 {
                if let Some(t) = &tap {
                    t.close(conn);
                }
            }
        }
    };
    let done2 = done.clone();
    let tap2 = tap.clone();
    std::thread::Builder::new()
        .name(format!("exec-proxy-{conn}-in"))
        .spawn(move || {
            pump(c_read, g_write, conn, Dir::ToGuest, tap.as_ref(), false);
            tell_of_a_client_that_left(&ends.0, ends.1, &ends.2);
            done();
        })?;
    std::thread::Builder::new()
        .name(format!("exec-proxy-{conn}-out"))
        .spawn(move || {
            // When the guest side ends, end the client side fully so an idle
            // client cannot keep the other pump (and the tap) alive.
            pump(g_read, c_write, conn, Dir::ToHost, tap2.as_ref(), true);
            done2();
        })?;
    Ok(())
}

/// The client ended its writing, and the guest was told that. A client that is
/// gone for good, now or later, is told as well, as it is without a proxy: the
/// guest's agent ends then what runs for nobody. Until the guest side is over.
fn tell_of_a_client_that_left(left: &AtomicU8, client: UnixStream, guest: &UnixStream) {
    let client = nanosb_platform::local::LocalStream::from(client);
    while left.load(Ordering::SeqCst) > 1 {
        if client.peer_gone() {
            let _ = guest.shutdown(Shutdown::Both);
            return;
        }
        std::thread::sleep(CLIENT_LOOK);
    }
}

/// Copies `src` to `dst` until EOF or an error. Tap first, then forward: the
/// tap is a non-blocking send, so the hot path never waits on recording.
fn pump(
    mut src: UnixStream,
    mut dst: UnixStream,
    conn: u64,
    dir: Dir,
    tap: Option<&ExecTap>,
    end_both: bool,
) {
    #[cfg(target_os = "linux")]
    let spliced = splice::pump(&src, &dst, conn, dir, tap);
    #[cfg(not(target_os = "linux"))]
    let spliced = false;
    let mut buf = vec![0u8; if spliced { 0 } else { BUF }];
    loop {
        if spliced {
            break;
        }
        let mut n = match src.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => n,
        };
        // Bulk output arrives in small pieces (the vsock muxer writes a
        // guest packet at a time): take what is already queued as well, so
        // one forward, one tap message and one decoder wake-up cover it.
        // Never waits: an interactive byte goes on at once.
        n += read_queued(&src, &mut buf[n..]);
        if let Some(t) = tap {
            t.data(conn, dir, &buf[..n]);
        }
        if dst.write_all(&buf[..n]).is_err() {
            break;
        }
    }
    let _ = dst.shutdown(if end_both {
        Shutdown::Both
    } else {
        Shutdown::Write
    });
    if end_both {
        let _ = src.shutdown(Shutdown::Both);
    }
}

/// Linux: the bytes move from socket to socket through a pipe in the
/// kernel (`splice`), never through this process; the tap gets a copy of
/// each piece through a second pipe (`tee`) that a thread of its own reads
/// and hands to [`ExecTap::data`] (a non-blocking send, as before), so the
/// hot path copies nothing and never waits on recording.
#[cfg(target_os = "linux")]
mod splice {
    use super::{Dir, ExecTap};
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
    use std::os::unix::net::UnixStream;

    /// Pipe capacity: what one splice moves at most.
    const PIPE: libc::c_int = 1 << 20;

    fn pipe() -> Option<(OwnedFd, OwnedFd)> {
        let mut fds = [0 as RawFd; 2];
        // SAFETY: pipe2 writes two fds into `fds`.
        if unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC) } != 0 {
            return None;
        }
        // SAFETY: fresh fds this process owns.
        let (r, w) = unsafe { (OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1])) };
        // A larger pipe moves more per call; the default (64 KiB) still works.
        // SAFETY: fcntl on an fd we own.
        unsafe { libc::fcntl(w.as_raw_fd(), libc::F_SETPIPE_SZ, PIPE) };
        Some((r, w))
    }

    /// splice(2) of up to `len` bytes; the result as the syscall gives it.
    fn splice(from: RawFd, to: RawFd, len: usize) -> isize {
        // SAFETY: no offsets (both ends are a pipe or a socket).
        unsafe {
            libc::splice(
                from,
                std::ptr::null_mut(),
                to,
                std::ptr::null_mut(),
                len,
                libc::SPLICE_F_MOVE,
            )
        }
    }

    /// Forwards `src` to `dst` until EOF or an error. `false`: the pipes
    /// could not be made or the first splice was refused (the caller copies
    /// instead; nothing has moved yet).
    pub(super) fn pump(
        src: &UnixStream,
        dst: &UnixStream,
        conn: u64,
        dir: Dir,
        tap: Option<&ExecTap>,
    ) -> bool {
        let Some((pr, pw)) = pipe() else { return false };
        let (teed, reader) = match tap {
            Some(t) => {
                let Some((tr, tw)) = pipe() else { return false };
                let t = t.clone();
                let Ok(reader) = std::thread::Builder::new()
                    .name(format!("exec-tap-{conn}"))
                    .spawn(move || read_copies(tr, conn, dir, &t))
                else {
                    return false;
                };
                (Some(tw), Some(reader))
            }
            None => (None, None),
        };
        let moved = forward(src, dst, &pr, &pw, teed.as_ref());
        // Every copy reaches the tap before the caller reports the close.
        drop(teed);
        if let Some(r) = reader {
            let _ = r.join();
        }
        moved
    }

    /// The splice loop of [`pump`]; `false` only when the first splice is
    /// refused.
    fn forward(
        src: &UnixStream,
        dst: &UnixStream,
        pr: &OwnedFd,
        pw: &OwnedFd,
        teed: Option<&OwnedFd>,
    ) -> bool {
        let (s, d) = (src.as_raw_fd(), dst.as_raw_fd());
        let mut first = true;
        loop {
            let n = splice(s, pw.as_raw_fd(), PIPE as usize);
            if n < 0 && first {
                let e = std::io::Error::last_os_error().raw_os_error();
                if matches!(e, Some(libc::EINVAL) | Some(libc::ENOSYS)) {
                    return false;
                }
            }
            first = false;
            if n <= 0 {
                break;
            }
            // Out of the pipe in pieces the tap has a copy of: tee copies
            // from the pipe's start without consuming, so tee what fits in
            // the tap's pipe, move exactly that on, repeat. Blocks only
            // while the tap's reader has not taken earlier copies (it never
            // waits on recording itself).
            let mut rest = n as usize;
            while rest > 0 {
                let step = match teed {
                    // SAFETY: tee between two pipes this process owns.
                    Some(tw) => unsafe { libc::tee(pr.as_raw_fd(), tw.as_raw_fd(), rest, 0) },
                    None => rest as isize,
                };
                if step <= 0 {
                    return true;
                }
                let mut moved = 0;
                while moved < step as usize {
                    let m = splice(pr.as_raw_fd(), d, step as usize - moved);
                    if m <= 0 {
                        return true;
                    }
                    moved += m as usize;
                }
                rest -= moved;
            }
        }
        true
    }

    /// The tap's side: hands each copy to the decoder queue.
    fn read_copies(tr: OwnedFd, conn: u64, dir: Dir, tap: &ExecTap) {
        let mut buf = vec![0u8; PIPE as usize];
        loop {
            // SAFETY: read into `buf`, valid for its length.
            let n = unsafe { libc::read(tr.as_raw_fd(), buf.as_mut_ptr().cast(), buf.len()) };
            if n == 0 {
                return;
            }
            if n < 0 {
                if std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted {
                    continue;
                }
                return;
            }
            tap.data(conn, dir, &buf[..n as usize]);
        }
    }
}

/// Bytes already queued on `src`, read without blocking into `buf` (0 when
/// none, at EOF or on an error: the next blocking read sees those).
fn read_queued(src: &UnixStream, buf: &mut [u8]) -> usize {
    use std::os::fd::AsRawFd;
    let mut got = 0;
    while got < buf.len() {
        // SAFETY: recv into the unwritten tail of `buf`, which is valid for
        // its length.
        let r = unsafe {
            libc::recv(
                src.as_raw_fd(),
                buf[got..].as_mut_ptr().cast(),
                buf.len() - got,
                libc::MSG_DONTWAIT,
            )
        };
        if r <= 0 {
            break;
        }
        got += r as usize;
    }
    got
}

#[cfg(test)]
mod tests {
    use super::*;
    use nanosb_monitor::{
        ActivityReader, ActivityWriter, Recorder, RecorderOptions, Redactor, WriterOptions,
    };
    use serde_json::{json, Value};
    use std::time::Instant;

    fn v1(v: &Value) -> Vec<u8> {
        let body = serde_json::to_vec(v).unwrap();
        let mut f = (body.len() as u32).to_le_bytes().to_vec();
        f.extend(body);
        f
    }

    fn read_v1(s: &mut UnixStream) -> Value {
        let mut len = [0u8; 4];
        s.read_exact(&mut len).unwrap();
        let mut body = vec![0u8; u32::from_le_bytes(len) as usize];
        s.read_exact(&mut body).unwrap();
        serde_json::from_slice(&body).unwrap()
    }

    /// A guest exec agent stand-in: answers each v1 request with started,
    /// one stdout chunk echoing the command, and exit 0.
    fn fake_agent(raw: &Path) -> JoinHandle<()> {
        let l = UnixListener::bind(raw).unwrap();
        std::thread::spawn(move || {
            for s in l.incoming() {
                let Ok(mut s) = s else { break };
                std::thread::spawn(move || loop {
                    let mut len = [0u8; 4];
                    if s.read_exact(&mut len).is_err() {
                        break;
                    }
                    let mut body = vec![0u8; u32::from_le_bytes(len) as usize];
                    if s.read_exact(&mut body).is_err() {
                        break;
                    }
                    let req: Value = serde_json::from_slice(&body).unwrap();
                    if req.get("type").and_then(Value::as_str) == Some("ping") {
                        let _ = s.write_all(&v1(&json!({"type":"pong"})));
                        continue;
                    }
                    let cmd = req["command"].as_str().unwrap_or("").to_owned();
                    for f in [
                        json!({"type":"started","pid":31}),
                        json!({"type":"stdout","data": format!("ran {cmd}\n")}),
                        json!({"type":"exit","code":0}),
                    ] {
                        let _ = s.write_all(&v1(&f));
                    }
                });
            }
        })
    }

    #[test]
    fn forwards_byte_exact_and_records_the_command() {
        let d = tempfile::tempdir().unwrap();
        let (public, raw) = (d.path().join("exec.sock"), d.path().join("exec-raw.sock"));
        let _agent = fake_agent(&raw);
        let act = d.path().join("activity");
        let (recorder, handle) = Recorder::start(
            ActivityWriter::open(&act, WriterOptions::default()).unwrap(),
            Arc::new(Redactor::with_random_key()),
            RecorderOptions::default(),
        );
        let (tap, decoder) = super::super::exec_tap::start(handle, None, true);
        let proxy = ExecProxy::start(&public, &raw, Some(tap)).unwrap();

        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(&public).unwrap().permissions().mode() & 0o777,
            0o600
        );

        let mut c = UnixStream::connect(&public).unwrap();
        c.write_all(&v1(
            &json!({"command":"whoami","args":[],"env":{"API_TOKEN":"tok-SECRETSECRET123"}}),
        ))
        .unwrap();
        assert_eq!(read_v1(&mut c)["pid"], 31);
        assert_eq!(read_v1(&mut c)["data"], "ran whoami\n");
        assert_eq!(read_v1(&mut c)["code"], 0);
        drop(c);

        proxy.stop();
        std::thread::sleep(Duration::from_millis(200));
        decoder_join(decoder);
        recorder.shutdown().unwrap();
        let kinds: Vec<String> = ActivityReader::open(&act)
            .unwrap()
            .iter_from(0)
            .map(|e| e.unwrap().kind)
            .collect();
        assert_eq!(
            kinds,
            [
                "exec.session.open",
                "exec.request",
                "exec.started",
                "exec.exit",
                "exec.session.close"
            ],
            "{kinds:?}"
        );
        let all: String = std::fs::read_dir(&act)
            .unwrap()
            .map(|e| {
                String::from_utf8_lossy(&std::fs::read(e.unwrap().path()).unwrap()).into_owned()
            })
            .collect();
        assert!(!all.contains("SECRETSECRET"));
    }

    /// The decoder ends once every tap clone is gone; bound the wait.
    fn decoder_join(h: JoinHandle<()>) {
        let start = Instant::now();
        while !h.is_finished() && start.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(h.is_finished(), "decoder did not finish");
        h.join().unwrap();
    }

    /// A client that leaves while its command says nothing: the guest's side is
    /// closed. One that only ended its writing still gets the answer.
    #[test]
    fn a_client_that_leaves_is_told_to_the_guest() {
        let d = tempfile::tempdir().unwrap();
        let (public, raw) = (d.path().join("exec.sock"), d.path().join("exec-raw.sock"));
        let guest = UnixListener::bind(&raw).unwrap();
        let proxy = ExecProxy::start(&public, &raw, None).unwrap();
        for leaves in [true, false] {
            let mut client = UnixStream::connect(&public).unwrap();
            client.write_all(b"sleep").unwrap();
            let (mut agent, _) = guest.accept().unwrap();
            agent
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            client.shutdown(Shutdown::Write).unwrap();
            let mut asked = Vec::new();
            agent.read_to_end(&mut asked).unwrap();
            assert_eq!(asked, b"sleep");
            std::thread::sleep(CLIENT_LOOK * 3);
            if leaves {
                drop(client);
                let start = Instant::now();
                while agent.write_all(b"x").is_ok() {
                    assert!(start.elapsed() < Duration::from_secs(5), "not told");
                    std::thread::sleep(Duration::from_millis(20));
                }
            } else {
                agent.write_all(b"done").unwrap();
                drop(agent);
                let mut got = Vec::new();
                client.read_to_end(&mut got).unwrap();
                assert_eq!(got, b"done");
            }
        }
        proxy.stop();
    }

    #[test]
    fn a_client_before_the_guest_listens_is_closed_not_hung() {
        let d = tempfile::tempdir().unwrap();
        let (public, raw) = (d.path().join("exec.sock"), d.path().join("exec-raw.sock"));
        let proxy = ExecProxy::start(&public, &raw, None).unwrap();
        let mut c = UnixStream::connect(&public).unwrap();
        // (Refused on macOS when it is closed already.)
        let _ = c.set_read_timeout(Some(Duration::from_secs(2)));
        let mut b = [0u8; 1];
        assert_eq!(
            c.read(&mut b).unwrap(),
            0,
            "closed when the guest is not up"
        );
        proxy.stop();
        assert!(!public.exists());
    }

    /// Bulk output through the proxy and the tap (the throughput gate's
    /// stream without a VM): a fake agent answers a v2 hello and sends
    /// `MIB` MiB of v2 STDOUT frames; read directly and through the proxy.
    /// Informational: `cargo test --release ... bulk_output -- --ignored`.
    #[test]
    #[ignore = "throughput measurement; run in release"]
    fn bulk_output_through_the_proxy() {
        use nanosb_protocol::exec_v2;
        const MIB: usize = 512;
        let d = tempfile::tempdir().unwrap();
        let (public, raw) = (d.path().join("exec.sock"), d.path().join("exec-raw.sock"));
        let listener = UnixListener::bind(&raw).unwrap();
        std::thread::spawn(move || {
            let frame = Arc::new(exec_v2::encode(
                exec_v2::kind::STDOUT,
                &vec![b'y'; 16 * 1024],
            ));
            let ack = Arc::new(v1(&json!({"type": "hello_ack", "version": 2})));
            for s in listener.incoming() {
                let mut s = s.unwrap();
                let (frame, ack) = (frame.clone(), ack.clone());
                std::thread::spawn(move || {
                    s.write_all(&ack).unwrap();
                    for _ in 0..MIB * 64 {
                        if s.write_all(&frame).is_err() {
                            return;
                        }
                    }
                });
            }
        });
        let (recorder, handle) = Recorder::start(
            ActivityWriter::open(&d.path().join("a"), WriterOptions::default()).unwrap(),
            Arc::new(Redactor::with_random_key()),
            RecorderOptions::default(),
        );
        let (tap, _decoder) = super::super::exec_tap::start(handle, None, true);
        let proxy = ExecProxy::start(&public, &raw, Some(tap)).unwrap();
        let measure = |path: &Path| {
            let mut s = UnixStream::connect(path).unwrap();
            let mut buf = vec![0u8; 256 * 1024];
            let want = MIB * 64 * (16 * 1024 + exec_v2::HEADER_LEN);
            let (start, mut got) = (Instant::now(), 0usize);
            while got < want {
                let n = s.read(&mut buf).unwrap();
                assert!(n > 0);
                got += n;
            }
            MIB as f64 / start.elapsed().as_secs_f64()
        };
        let direct = (0..3).map(|_| measure(&raw)).fold(0.0, f64::max);
        let proxied = (0..3).map(|_| measure(&public)).fold(0.0, f64::max);
        println!(
            "direct {direct:.0} MiB/s, proxied with the tap {proxied:.0} MiB/s ({:+.1} %)",
            (proxied / direct - 1.0) * 100.0
        );
        proxy.stop();
        drop(recorder);
    }

    /// Added round-trip latency of the proxy hop (design gate: <= 100 µs p99,
    /// measured in a release build: `cargo test --release ... -- --ignored`).
    #[test]
    #[ignore = "latency measurement; run in release"]
    fn latency_gate() {
        let d = tempfile::tempdir().unwrap();
        let (public, raw) = (d.path().join("exec.sock"), d.path().join("exec-raw.sock"));
        let _agent = fake_agent(&raw);
        let (recorder, handle) = Recorder::start(
            ActivityWriter::open(&d.path().join("a"), WriterOptions::default()).unwrap(),
            Arc::new(Redactor::with_random_key()),
            RecorderOptions::default(),
        );
        let (tap, _decoder) = super::super::exec_tap::start(handle, None, true);
        let proxy = ExecProxy::start(&public, &raw, Some(tap)).unwrap();
        let ping = v1(&json!({"type":"ping"}));
        let measure = |path: &Path| {
            let mut s = UnixStream::connect(path).unwrap();
            let mut t = Vec::with_capacity(5000);
            for i in 0..5200 {
                let start = Instant::now();
                s.write_all(&ping).unwrap();
                let _ = read_v1(&mut s);
                if i >= 200 {
                    t.push(start.elapsed().as_nanos() as u64);
                }
            }
            t.sort_unstable();
            (t[t.len() / 2], t[t.len() * 99 / 100])
        };
        let (d50, d99) = measure(&raw);
        let (p50, p99) = measure(&public);
        let added99 = p99.saturating_sub(d99) as f64 / 1000.0;
        println!(
            "direct p50 {:.1} µs p99 {:.1} µs | proxied p50 {:.1} µs p99 {:.1} µs | added p99 {added99:.1} µs",
            d50 as f64 / 1000.0, d99 as f64 / 1000.0, p50 as f64 / 1000.0, p99 as f64 / 1000.0
        );
        proxy.stop();
        drop(recorder);
        assert!(
            added99 <= 100.0,
            "proxy adds {added99:.1} µs at p99 (gate 100 µs)"
        );
    }
}
