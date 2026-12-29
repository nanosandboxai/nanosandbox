//! W1 WHP spike (throwaway). Boots an Alpine x86_64 ext4 root disk under
//! libkrun `main` on Windows (WHP) and drives the device-matrix checks.
//!
//!   boot run   [opts] -- <guest sh script>   boot once; print guest output
//!   boot bench N -- <run args>               N child boots, time to SPIKE_OK
//!   boot pause [--cycles N] [--secs S] -- <run args>   suspend the child VMM, measure clock skew
//!
//! run options:
//!   --vcpus N  --ram MiB  --root IMG  --root-ro  --data IMG
//!   --share TAG=DIR        virtio-fs share (guest: mount -t virtiofs TAG /mnt)
//!   --vsock-sock PATH      map guest vsock port 1024 to host AF_UNIX PATH (listen)
//!   --agent-test           connect to --vsock-sock and do one exec-agent round trip
//!   --tsi                  vsock device with TSI (HIJACK_INET), no virtio-net
//!   --vsock                plain vsock device (carries host time sync to krun-init)
//!   --gvproxy EXE          start gvproxy, attach virtio-net (unixstream), DHCP
//!   --expose H:G           after the guest prints READY<G>, publish 127.0.0.1:H -> guest:G
//!   --stdin TEXT           write TEXT + "\n" to the console stdin pipe, then close it
//!   --stdin-forward        copy this process's stdin to the console stdin pipe
//!   --script-file F       read the guest script from F instead of after `--`
//!   --dir DIR  --log LEVEL  --timeout SECS
use std::io::{BufRead, BufReader, Read, Write};
use std::os::windows::io::{AsHandle, AsRawHandle};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, anyhow, bail};

mod share;

const MAC: [u8; 6] = [0x5a, 0x94, 0xef, 0xe4, 0x0c, 0xee]; // gvproxy static lease -> 192.168.127.2
const GUEST_IP: &str = "192.168.127.2";
const NET_FEATURES: u32 = (1 << 0) | (1 << 1) | (1 << 7) | (1 << 10) | (1 << 11) | (1 << 14);
const AGENT_PORT: u32 = 1024;

static LINES: Mutex<Vec<String>> = Mutex::new(Vec::new());
static GVPROXY: Mutex<Option<std::process::Child>> = Mutex::new(None);

fn now_epoch() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs_f64()
}

fn finish(code: i32) -> ! {
    if let Some(mut c) = GVPROXY.lock().unwrap().take() {
        let _ = c.kill();
    }
    let _ = std::io::stdout().flush();
    std::process::exit(code)
}

#[derive(Default)]
struct Opts {
    vcpus: u8,
    ram: u32,
    root: String,
    root_ro: bool,
    data: Option<String>,
    shares: Vec<(String, String)>,
    vsock_sock: Option<String>,
    agent_test: bool,
    tsi: bool,
    vsock: bool,
    gvproxy: Option<String>,
    expose: Option<(u16, u16)>,
    stdin: Option<String>,
    stdin_forward: bool,
    dir: String,
    log: String,
    timeout: u64,
    script: String,
}

fn parse_run(args: &[String]) -> anyhow::Result<Opts> {
    let mut o = Opts {
        vcpus: 2,
        ram: 1024,
        root: r"C:\dev\spike\img\rootfs.ext4".into(),
        dir: r"C:\dev\spike\run\default".into(),
        log: "warn".into(),
        timeout: 120,
        ..Default::default()
    };
    let mut i = 0;
    let val = |i: &mut usize| -> anyhow::Result<String> {
        *i += 1;
        args.get(*i).cloned().ok_or_else(|| anyhow!("missing value for {}", args[*i - 1]))
    };
    while i < args.len() {
        match args[i].as_str() {
            "--vcpus" => o.vcpus = val(&mut i)?.parse()?,
            "--ram" => o.ram = val(&mut i)?.parse()?,
            "--root" => o.root = val(&mut i)?,
            "--root-ro" => o.root_ro = true,
            "--data" => o.data = Some(val(&mut i)?),
            "--share" => {
                let v = val(&mut i)?;
                let (t, p) = v.split_once('=').ok_or_else(|| anyhow!("--share TAG=DIR"))?;
                o.shares.push((t.into(), p.into()));
            }
            "--vsock-sock" => o.vsock_sock = Some(val(&mut i)?),
            "--agent-test" => o.agent_test = true,
            "--tsi" => o.tsi = true,
            "--vsock" => o.vsock = true,
            "--gvproxy" => o.gvproxy = Some(val(&mut i)?),
            "--expose" => {
                let v = val(&mut i)?;
                let (h, g) = v.split_once(':').ok_or_else(|| anyhow!("--expose H:G"))?;
                o.expose = Some((h.parse()?, g.parse()?));
            }
            "--stdin" => o.stdin = Some(val(&mut i)?),
            "--stdin-forward" => o.stdin_forward = true,
            "--dir" => o.dir = val(&mut i)?,
            "--log" => o.log = val(&mut i)?,
            "--timeout" => o.timeout = val(&mut i)?.parse()?,
            "--script-file" => o.script = std::fs::read_to_string(val(&mut i)?)?.replace("\r\n", "\n"),
            "--" => {
                o.script = args[i + 1..].join(" ");
                break;
            }
            a => bail!("unknown option {a}"),
        }
        i += 1;
    }
    if o.script.is_empty() {
        bail!("missing -- <script> or --script-file");
    }
    Ok(o)
}

fn log_level(s: &str) -> krun::LogLevel {
    match s {
        "off" => krun::LogLevel::Off,
        "error" => krun::LogLevel::Error,
        "info" => krun::LogLevel::Info,
        "debug" => krun::LogLevel::Debug,
        "trace" => krun::LogLevel::Trace,
        _ => krun::LogLevel::Warn,
    }
}

fn wait_path(p: &str, t: Duration) -> bool {
    let s = Instant::now();
    while s.elapsed() < t {
        if std::path::Path::new(p).exists() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    false
}

fn wait_line(needle: &str, t: Duration) -> bool {
    let s = Instant::now();
    while s.elapsed() < t {
        if LINES.lock().unwrap().iter().any(|l| l.contains(needle)) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    false
}

/// Drive-relative URL form gvproxy (Go) accepts for AF_UNIX on Windows.
fn gv_url(p: &str) -> String {
    let rest = p.get(2..).filter(|_| p.as_bytes().get(1) == Some(&b':')).unwrap_or(p);
    format!("unix://{}", rest.replace('\\', "/"))
}

fn run(o: Opts) -> anyhow::Result<()> {
    let t0 = Instant::now();
    krun::init_log(None, log_level(&o.log), krun::LogStyle::Never, krun::LogOptions::empty())
        .map_err(|e| anyhow!("init_log: {e:?}"))?;
    std::fs::create_dir_all(&o.dir)?;

    // Watchdog.
    let timeout = o.timeout;
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_secs(timeout));
        println!("[host] TIMEOUT after {timeout}s");
        finish(124);
    });

    // gvproxy (virtio-net backend over an AF_UNIX stream, qemu framing).
    let mut net_sock = None;
    let mut api_sock = None;
    if let Some(gv) = &o.gvproxy {
        let qemu = format!(r"{}\gvq.sock", o.dir);
        let api = format!(r"{}\gva.sock", o.dir);
        let _ = std::fs::remove_file(&qemu);
        let _ = std::fs::remove_file(&api);
        let log = std::fs::File::create(format!(r"{}\gvproxy.log", o.dir))?;
        let args = ["-listen-qemu".to_string(), gv_url(&qemu), "-listen".into(), gv_url(&api), "-ssh-port".into(), "-1".into(), "-debug".into()];
        println!("[host] gvproxy {}", args.join(" "));
        let child = Command::new(gv)
            .args(&args)
            .stdin(Stdio::null())
            .stdout(log.try_clone()?)
            .stderr(log)
            .spawn()
            .context("spawn gvproxy")?;
        *GVPROXY.lock().unwrap() = Some(child);
        if !wait_path(&qemu, Duration::from_secs(15)) {
            bail!("gvproxy did not create {qemu}");
        }
        net_sock = Some(qemu);
        api_sock = Some(api);
    }

    // Init: NullFs root with the init overlay, then pivot to /dev/vda (ext4).
    let argv = ["/bin/sh", "-c", o.script.as_str()];
    let mut ib = krun_init::Config::builder()
        .args(&argv)
        .workdir("/")
        .env(&["PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin", "HOME=/root"])
        .set_root_disk_remount("/dev/vda", Some("ext4"), if o.root_ro { Some("ro,noload") } else { None });
    if net_sock.is_some() {
        ib = ib.dhcp(true);
    }
    let init = ib.build();
    let mut payload = krun::Payload::load_krunfw().map_err(|e| anyhow!("Payload::load_krunfw: {e:?}"))?;
    let mut rootfs = krun::FsDevice::new_null("/dev/root").map_err(|e| anyhow!("FsDevice::new_null: {e:?}"))?;
    let mut overlay = krun::FsOverlay::new();
    for d in ["dev", "proc", "sys", "newroot"] {
        overlay.add_dir(d, 0o040_755).map_err(|e| anyhow!("overlay.add_dir: {e:?}"))?;
    }
    init.apply(&mut overlay, &mut payload).map_err(|e| anyhow!("init.apply: {e}"))?;
    rootfs.set_overlay(overlay);

    // Console on anonymous pipes (not the process console).
    let (in_r, mut in_w) = std::io::pipe()?;
    let (out_r, out_w) = std::io::pipe()?;
    let (err_r, err_w) = std::io::pipe()?;
    let mut cb = krun::ConsoleDevice::builder();
    cb.add_default_console(Some(in_r.as_handle()), Some(out_w.as_handle()), Some(err_w.as_handle()))
        .map_err(|e| anyhow!("add_default_console: {e:?}"))?;
    let console = cb.build().map_err(|e| anyhow!("ConsoleDevice::build: {e:?}"))?;

    let mut devices = krun::MmioDeviceManager::new();
    devices.add(rootfs);
    devices.add(console);
    devices.add(krun::BalloonDevice::new().map_err(|e| anyhow!("BalloonDevice: {e:?}"))?);
    devices.add(krun::RngDevice::new().map_err(|e| anyhow!("RngDevice: {e:?}"))?);
    let mut root = krun::BlockDevice::new("vda", &o.root, krun::DiskFormat::Raw).map_err(|e| anyhow!("BlockDevice root: {e:?}"))?;
    root.set_read_only(o.root_ro);
    devices.add(root);
    if let Some(d) = &o.data {
        devices.add(krun::BlockDevice::new("vdb", d, krun::DiskFormat::Raw).map_err(|e| anyhow!("BlockDevice data: {e:?}"))?);
    }
    for (tag, dir) in &o.shares {
        // WIN-71: POSIX names on NTFS need per-directory case sensitivity.
        let t = Instant::now();
        let (seen, changed) = share::make_tree_case_sensitive(std::path::Path::new(dir))
            .with_context(|| format!("make share {tag} case-sensitive"))?;
        println!("[host] share {tag}: case-sensitive dirs {seen} ({changed} changed) in {} ms", t.elapsed().as_millis());
        devices.add(krun::FsDevice::new(tag, dir).map_err(|e| anyhow!("FsDevice::new {tag}: {e:?}"))?);
    }
    if o.vsock_sock.is_some() || o.tsi || o.vsock {
        let flags = if o.tsi { krun::TsiFlags::HIJACK_INET } else { krun::TsiFlags::empty() };
        let mut v = krun::VsockDevice::new(3, flags).map_err(|e| anyhow!("VsockDevice: {e:?}"))?;
        if let Some(p) = &o.vsock_sock {
            let _ = std::fs::remove_file(p);
            v.add_unix_port(AGENT_PORT, p, true);
        }
        devices.add(v);
    }
    if let Some(s) = &net_sock {
        devices.add(
            krun::NetDevice::new_unixstream_path("eth0", s, &MAC, NET_FEATURES, krun::NetFlags::empty())
                .map_err(|e| anyhow!("NetDevice::new_unixstream_path: {e:?}"))?,
        );
    }

    let vmm = krun::VmmBuilder::new()
        .vcpus(o.vcpus)
        .map_err(|e| anyhow!("vcpus: {e:?}"))?
        .ram_mib(o.ram)
        .map_err(|e| anyhow!("ram_mib: {e:?}"))?
        .payload(payload)
        .devices(devices)
        .build()
        .map_err(|e| anyhow!("VmmBuilder::build: {e:?}"))?;
    println!("[host] vmm built after {} ms", t0.elapsed().as_millis());

    // Guest stdout / stderr readers.
    std::thread::spawn(move || {
        let mut seen = false;
        for line in BufReader::new(out_r).lines() {
            let Ok(line) = line else { break };
            println!("{line}");
            if !seen && line.contains("SPIKE_OK") {
                seen = true;
                println!("[host] SPIKE_OK after {} ms", t0.elapsed().as_millis());
            }
            let _ = std::io::stdout().flush();
            LINES.lock().unwrap().push(line);
        }
    });
    std::thread::spawn(move || {
        for line in BufReader::new(err_r).lines() {
            let Ok(line) = line else { break };
            println!("[guest-stderr] {line}");
            LINES.lock().unwrap().push(line);
        }
    });
    if let Some(text) = o.stdin.clone() {
        in_w.write_all(format!("{text}\n").as_bytes())?;
        drop(in_w);
    } else if o.stdin_forward {
        let mut in_w = in_w;
        std::thread::spawn(move || {
            let mut buf = [0u8; 4096];
            loop {
                match std::io::stdin().read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        if in_w.write_all(&buf[..n]).is_err() || in_w.flush().is_err() {
                            break;
                        }
                    }
                }
            }
        });
    } else {
        std::mem::forget(in_w);
    }
    // out_w / err_w stay borrowed by the console until the process exits.

    if o.agent_test {
        let p = o.vsock_sock.clone().unwrap();
        std::thread::spawn(move || {
            let code = match agent_round_trip(&p) {
                Ok(()) => 0,
                Err(e) => {
                    println!("[host] AGENT_FAIL {e:#}");
                    1
                }
            };
            finish(code);
        });
    }
    if let Some((h, g)) = o.expose {
        let api = api_sock.clone().ok_or_else(|| anyhow!("--expose needs --gvproxy"))?;
        std::thread::spawn(move || {
            let code = match expose_and_fetch(&api, h, g) {
                Ok(()) => 0,
                Err(e) => {
                    println!("[host] FORWARD_FAIL {e:#}");
                    1
                }
            };
            finish(code);
        });
    }

    vmm.run();
    unreachable!()
}

fn agent_round_trip(path: &str) -> anyhow::Result<()> {
    if !wait_path(path, Duration::from_secs(30)) {
        bail!("{path} never appeared");
    }
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        let t = Instant::now();
        let mut s = uds_windows::UnixStream::connect(path).context("AF_UNIX connect")?;
        let req = serde_json::json!({"command": "/bin/uname", "args": ["-a"]}).to_string();
        s.write_all(&(req.len() as u32).to_le_bytes())?;
        s.write_all(req.as_bytes())?;
        let mut out = String::new();
        let mut code = None;
        loop {
            let mut len = [0u8; 4];
            if s.read_exact(&mut len).is_err() {
                break;
            }
            let mut buf = vec![0u8; u32::from_le_bytes(len) as usize];
            s.read_exact(&mut buf)?;
            let v: serde_json::Value = serde_json::from_slice(&buf)?;
            match v["type"].as_str() {
                Some("stdout") => out.push_str(v["data"].as_str().unwrap_or("")),
                Some("exit") => {
                    code = v["code"].as_i64();
                    break;
                }
                Some("error") => bail!("agent error: {v}"),
                _ => {}
            }
        }
        if let Some(c) = code {
            println!("[host] AGENT_OK exit={c} rtt_ms={} stdout={}", t.elapsed().as_millis(), out.trim());
            return Ok(());
        }
        if Instant::now() > deadline {
            bail!("no exit event from the agent (connection closed early every time)");
        }
        std::thread::sleep(Duration::from_millis(250));
    }
}

fn expose_and_fetch(api: &str, host_port: u16, guest_port: u16) -> anyhow::Result<()> {
    if !wait_line(&format!("READY{guest_port}"), Duration::from_secs(90)) {
        bail!("guest never printed READY{guest_port}");
    }
    let body = format!(r#"{{"local":"127.0.0.1:{host_port}","remote":"{GUEST_IP}:{guest_port}"}}"#);
    let req = format!(
        "POST /services/forwarder/expose HTTP/1.0\r\nHost: unix\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
        body.len(),
        body
    );
    let mut s = uds_windows::UnixStream::connect(api).context("connect gvproxy API socket")?;
    s.write_all(req.as_bytes())?;
    let mut resp = String::new();
    s.read_to_string(&mut resp)?;
    println!("[host] expose -> {}", resp.lines().next().unwrap_or(""));
    if !resp.contains(" 200") {
        bail!("expose failed: {resp}");
    }
    let t = Instant::now();
    let mut c = std::net::TcpStream::connect(("127.0.0.1", host_port)).context("connect 127.0.0.1")?;
    c.set_read_timeout(Some(Duration::from_secs(10)))?;
    c.write_all(b"GET / HTTP/1.0\r\n\r\n")?;
    let mut got = String::new();
    let _ = c.read_to_string(&mut got);
    println!("[host] HOST_FETCH {} ms: {}", t.elapsed().as_millis(), got.replace("\r\n", " | ").trim());
    if !got.contains("GUEST") {
        bail!("unexpected response");
    }
    Ok(())
}

fn spawn_child(args: &[String]) -> anyhow::Result<std::process::Child> {
    let mut a = vec!["run".to_string()];
    a.extend_from_slice(args);
    Ok(Command::new(std::env::current_exe()?)
        .args(&a)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?)
}

fn bench(n: usize, args: &[String]) -> anyhow::Result<()> {
    let mut times = Vec::new();
    for i in 0..n {
        let t = Instant::now();
        let mut child = spawn_child(args)?;
        let out = child.stdout.take().unwrap();
        let mut hit = None;
        let mut last = Vec::new();
        for line in BufReader::new(out).lines() {
            let line = line?;
            if hit.is_none() && line.contains("SPIKE_OK") && !line.starts_with("[host]") {
                hit = Some(t.elapsed());
            }
            last.push(line);
        }
        let st = child.wait()?;
        let total = t.elapsed();
        match hit {
            Some(h) => {
                println!("run {}: SPIKE_OK {} ms, process exit {} ms, status {st}", i + 1, h.as_millis(), total.as_millis());
                times.push(h.as_millis());
            }
            None => println!("run {}: no SPIKE_OK, status {st}, tail: {:?}", i + 1, &last[last.len().saturating_sub(5)..]),
        }
    }
    times.sort();
    if !times.is_empty() {
        println!("median SPIKE_OK ms over {} runs: {} (all: {:?})", times.len(), times[times.len() / 2], times);
    }
    Ok(())
}

#[link(name = "ntdll")]
unsafe extern "system" {
    fn NtSuspendProcess(h: *mut std::ffi::c_void) -> i32;
    fn NtResumeProcess(h: *mut std::ffi::c_void) -> i32;
}

/// `boot pause [--cycles N] [--secs S] -- <run args>`: run the guest
/// (guest/probe.sh answers each console input line with `PROBE <epoch.nanos>`)
/// in a child VMM process, suspend the whole process N times for S seconds,
/// and measure guest - host wall clock NTP-style right after each resume and
/// 3 s later: skew = guest - (t_send + t_recv) / 2, uncertainty +-RTT/2.
/// PASS when |skew| + RTT/2 < 1 s for every measurement.
fn pause(args: &[String]) -> anyhow::Result<()> {
    use std::sync::mpsc;
    let mut cycles = 1usize;
    let mut secs = 10u64;
    let mut i = 0;
    while i < args.len() && args[i] != "--" {
        match args[i].as_str() {
            "--cycles" => { i += 1; cycles = args[i].parse()?; }
            "--secs" => { i += 1; secs = args[i].parse()?; }
            a => bail!("unknown pause option {a}"),
        }
        i += 1;
    }
    let mut rest: Vec<String> = vec!["--stdin-forward".into()];
    rest.extend(args.iter().skip(i + 1).cloned());
    let mut a = vec!["run".to_string()];
    a.extend(rest);
    let mut child = Command::new(std::env::current_exe()?)
        .args(&a)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()?;
    let h = child.as_raw_handle();
    let mut input = child.stdin.take().unwrap();
    let out = child.stdout.take().unwrap();
    let (tx, rx) = mpsc::channel::<String>();
    std::thread::spawn(move || {
        for line in BufReader::new(out).lines() {
            let Ok(line) = line else { break };
            if tx.send(line).is_err() {
                break;
            }
        }
    });
    // One NTP-style probe: (skew, half round trip), or None on timeout.
    let mut probe = |wait: Duration| -> anyhow::Result<Option<(f64, f64)>> {
        while rx.try_recv().is_ok() {}
        let t0 = now_epoch();
        input.write_all(b"p\n")?;
        input.flush()?;
        let deadline = Instant::now() + wait;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            let Ok(line) = rx.recv_timeout(left) else { return Ok(None) };
            if let Some(g) = line.trim().strip_prefix("PROBE ").and_then(|t| t.trim().parse::<f64>().ok()) {
                let t1 = now_epoch();
                return Ok(Some((g - (t0 + t1) / 2.0, (t1 - t0) / 2.0)));
            }
            if !line.starts_with('p') && !line.trim().is_empty() {
                println!("[guest] {line}");
            }
        }
    };
    // Wait for the guest to boot and answer.
    let boot = Instant::now();
    let mut before = loop {
        if let Some(r) = probe(Duration::from_millis(500))? {
            break r;
        }
        if boot.elapsed() > Duration::from_secs(60) {
            bail!("guest never answered a probe");
        }
    };
    println!("PAUSE_START skew={:+.3} rtt/2={:.3}", before.0, before.1);
    let bound = |r: (f64, f64)| r.0.abs() + r.1;
    let (mut worst_first, mut worst_after, mut ok_cycles) = (0.0f64, 0.0f64, 0);
    for c in 1..=cycles {
        let r = unsafe { NtSuspendProcess(h) };
        if r != 0 {
            bail!("NtSuspendProcess -> {r:#x}");
        }
        std::thread::sleep(Duration::from_secs(secs));
        let r = unsafe { NtResumeProcess(h) };
        if r != 0 {
            bail!("NtResumeProcess -> {r:#x}");
        }
        let first = probe(Duration::from_secs(10))?.ok_or_else(|| anyhow!("no probe answer after resume"))?;
        std::thread::sleep(Duration::from_secs(3));
        let after = probe(Duration::from_secs(10))?.ok_or_else(|| anyhow!("no probe answer 3 s after resume"))?;
        println!(
            "PAUSE_CYCLE {c} before={:+.3} first={:+.3}(rtt/2 {:.3}) after_3s={:+.3}(rtt/2 {:.3})",
            before.0, first.0, first.1, after.0, after.1
        );
        worst_first = worst_first.max(bound(first));
        worst_after = worst_after.max(bound(after));
        if bound(first) < 1.0 && bound(after) < 1.0 {
            ok_cycles += 1;
        }
        before = after;
    }
    let _ = child.kill();
    let _ = child.wait();
    let ok = ok_cycles == cycles;
    println!(
        "PAUSE_SUMMARY cycles_ok={ok_cycles}/{cycles} pause_s={secs} max(|skew|+rtt/2) first={worst_first:.3} after_3s={worst_after:.3} -> {}",
        if ok { "PASS" } else { "FAIL" }
    );
    if !ok {
        finish(1);
    }
    Ok(())
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let res = match args.first().map(String::as_str) {
        Some("run") => parse_run(&args[1..]).and_then(run),
        Some("bench") => {
            let n = args.get(1).and_then(|n| n.parse().ok()).unwrap_or(5);
            let rest = args.iter().skip_while(|a| *a != "--").skip(1).cloned().collect::<Vec<_>>();
            bench(n, &rest)
        }
        Some("pause") => pause(&args[1..]),
        _ => Err(anyhow!("usage: boot run|bench N|pause ... (see source header)")),
    };
    if let Err(e) = res {
        println!("[host] ERROR {e:#}");
        finish(1);
    }
    finish(0);
}
