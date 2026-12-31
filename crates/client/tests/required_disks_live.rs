//! Disks that a sandbox must not run without (`MountSpec.required`, and shared
//! volumes) where its root is a folder, as the containerd shim starts it: they are
//! mounted before the first instruction of the program, a disk that cannot be used
//! stops the start with a reason, and the program sees nothing else of it.
//! With real microVMs, on macOS (HVF) and Linux (KVM).
//!
//!   (build and codesign `nanosb` and `nanosb-runtime` as for `unix_disk_live`)
//!   NANOSB_RUNTIME_BIN=target/release/nanosb-runtime \
//!     cargo test -p nanosb-client --test required_disks_live -- --ignored --nocapture
//!
//! `nanosb` is `NANOSB_CLI`, else beside `NANOSB_RUNTIME_BIN`. Needs libkrun +
//! libkrunfw, gvproxy, the exec agent and internet access (image pull). Everything
//! lies in a `NANOSB_HOME` of its own, which `NANOSB_TEST_KEEP=1` keeps.
#![cfg(unix)]

use std::fs::File;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use nanosb_client::protocol::{DockerConfig, DockerState, MountSpec, PullPolicy, SandboxSpec};
use nanosb_client::{Sandbox, SandboxBuilder, SandboxClient, VolumeBuilder};
use nanosb_protocol::Capability;

mod live_common;

const HOME: &str = "/home/developer";
const MIB: u64 = 1 << 20;

/// A nanosandbox home with a helper, whose images are unpacked into folders.
struct Host {
    helper: Child,
    dir: PathBuf,
    client: SandboxClient,
}

impl Host {
    fn start(tag: &str) -> Host {
        // Short: the socket paths must fit a sockaddr_un.
        let dir = PathBuf::from(format!("/tmp/nsbr-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let socket = dir.join("helper.sock");
        let helper = Command::new(live_common::runtime_bin())
            .env("NANOSB_HOME", &dir)
            .env("NANOSB_OCI_ROOTFS", "dir")
            .args(["serve", "--socket"])
            .arg(&socket)
            .spawn()
            .expect("spawn nanosb-runtime");
        let deadline = Instant::now() + Duration::from_secs(15);
        let client = loop {
            match SandboxClient::connect(&socket) {
                Ok(c) => break c,
                Err(e) => assert!(Instant::now() < deadline, "helper never answered: {e}"),
            }
            std::thread::sleep(Duration::from_millis(50));
        };
        Host {
            helper,
            dir,
            client,
        }
    }

    /// A formatted disk in a folder of its own, as the shim finds one on its node.
    fn disk(&self, name: &str) -> PathBuf {
        let made = self
            .client
            .volume_create(VolumeBuilder::shared(name, 64 * MIB).build())
            .unwrap();
        let folder = self.dir.join("disks").join(name);
        std::fs::create_dir_all(&folder).unwrap();
        let disk = folder.join("disk.raw");
        std::fs::copy(made.disk_image.unwrap(), &disk).unwrap();
        self.client.volume_remove(name).unwrap();
        disk
    }

    fn nanosb(&self) -> Command {
        let bin = std::env::var_os("NANOSB_CLI").map(PathBuf::from);
        let bin = bin.unwrap_or_else(|| live_common::runtime_bin().with_file_name("nanosb"));
        let mut cmd = Command::new(bin);
        cmd.env("NANOSB_HOME", &self.dir)
            .env("NANOSB_OCI_ROOTFS", "dir")
            .stdin(Stdio::null());
        cmd
    }

    /// A folder with the files of the test image.
    fn root(&self, name: &str) -> PathBuf {
        static TAR: OnceLock<Vec<u8>> = OnceLock::new();
        let tar = TAR.get_or_init(|| {
            let out = self.dir.join("out");
            std::fs::create_dir(&out).unwrap();
            let sb = SandboxBuilder::new(image())
                .name("tar")
                .cpus(1)
                .memory_mb(512)
                .mount(out.to_str().unwrap(), "/out");
            let sb = self.client.create_with(sb).expect("create");
            sh(&sb, "cd / && tar cf /out/root.tar bin sbin lib usr etc");
            end(&sb);
            std::fs::read(out.join("root.tar")).unwrap()
        });
        let root = self.dir.join(name);
        std::fs::create_dir(&root).unwrap();
        let file = self.dir.join(format!("{name}.tar"));
        std::fs::write(&file, tar).unwrap();
        let done = Command::new("tar")
            .arg("xf")
            .arg(&file)
            .arg("-C")
            .arg(&root)
            .status()
            .unwrap();
        assert!(done.success());
        root
    }

    fn spec(&self, root: &Path, command: &[&str], mounts: &[MountSpec]) -> serde_json::Value {
        serde_json::json!({
            "image": "none",
            "rootfs": { "kind": "local_dir", "path": root },
            "command": command[0],
            "command_args": command[1..],
            "cpus": 1,
            "memory_mb": 512,
            "network": { "enabled": false },
            "mounts": mounts,
        })
    }

    /// Run a spec to its end as the shim does. Every name is used once.
    fn run(&self, name: &str, spec: &serde_json::Value) -> Ran {
        let file = self.dir.join(format!("{name}.json"));
        std::fs::write(&file, spec.to_string()).unwrap();
        let mut child = self
            .nanosb()
            .args(["supervise", "--foreground", "--name", name, "--spec"])
            .arg(&file)
            .stdout(Stdio::null())
            .stderr(File::create(self.dir.join(format!("{name}.err"))).unwrap())
            .spawn()
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(180);
        let status = loop {
            if let Some(status) = child.try_wait().unwrap() {
                break status;
            }
            if Instant::now() > deadline {
                let _ = child.kill();
                panic!("{name} does not end: {}", self.dir.display());
            }
            std::thread::sleep(Duration::from_millis(10));
        };
        let dir = self.dir.join("sandboxes").join(name);
        let read = |p: &str| std::fs::read(dir.join(p)).unwrap_or_default();
        Ran {
            code: status.code().expect("an exit code"),
            state: serde_json::from_slice(&read("state.json")).unwrap_or_default(),
            console: String::from_utf8_lossy(&read("logs/console.log")).replace('\r', ""),
        }
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        // Its sandboxes run on without it.
        for sb in self.client.list(false).unwrap_or_default() {
            let _ = self.client.sandbox(sb.name).stop(true);
        }
        let _ = self.helper.kill();
        let _ = self.helper.wait();
        if std::env::var_os("NANOSB_TEST_KEEP").is_none() {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }
}

#[derive(Debug)]
struct Ran {
    code: i32,
    state: serde_json::Value,
    console: String,
}

impl Ran {
    /// The reason of a start that failed.
    #[track_caller]
    fn refused(&self) -> &str {
        assert_eq!(self.code, 1, "{self:#?}");
        assert_eq!(self.state["state"], "error", "{self:#?}");
        assert_ne!(self.state["workload_ended"], true, "{self:#?}");
        self.state["failure"]["reason"].as_str().expect("a reason")
    }
}

/// A change of a sandbox's spec.
type Change<'a> = &'a dyn Fn(&mut serde_json::Value);

fn image() -> String {
    std::env::var("NANOSB_TEST_IMAGE").unwrap_or("library/alpine:latest".into())
}

/// As the containerd shim asks for a pod's volume.
fn required(disk: &Path, at: &str) -> MountSpec {
    MountSpec {
        disk_image: Some("raw".into()),
        fstype: Some("ext4".into()),
        options: ["discard", "nodev", "nosuid"].map(Into::into).to_vec(),
        required: true,
        ..MountSpec::bind(disk.to_str().unwrap(), at)
    }
}

fn sh(sb: &Sandbox, script: &str) -> String {
    let out = sb.exec("sh", &["-c", script]).expect("exec");
    assert_eq!(out.exit_code, 0, "{script}: {}{}", out.stdout, out.stderr);
    out.stdout.trim().to_string()
}

fn end(sb: &Sandbox) {
    sb.stop(false).unwrap();
    sb.wait_until_stopped(Duration::from_secs(60)).unwrap();
    sb.remove(true).unwrap();
}

/// The first thing each program does is to look for what the one before it wrote, and
/// to write itself. A program that ran before the mount finds nothing, and leaves
/// what it wrote in the folder below.
#[test]
#[ignore = "boots microVMs"]
fn the_first_write_of_a_program_is_in_the_volume() {
    let h = Host::start("race");
    let (root, disk) = (h.root("root"), h.disk("d"));
    const RUNS: usize = 40;
    for n in 1..=RUNS {
        // Also without a shell, whose start takes some time.
        let (last, next) = (format!("/data/open/{}", n - 1), format!("/data/open/{n}"));
        let command: &[&str] = match n {
            // Open for the runs as another user.
            1 => &["/bin/mkdir", "-m", "777", "/data/open"],
            2 => &["/bin/mkdir", "/data/open/2"],
            _ if n % 2 == 0 => &["/bin/cp", "-r", &last, &next],
            _ => &["/bin/sh", "-c", "[ -d $0 ] && exec mkdir $1", &last, &next],
        };
        let mut spec = h.spec(&root, command, &[required(&disk, "/data")]);
        if n % 3 == 0 {
            spec["user"] = "1000:1000".into();
        }
        let ran = h.run(&format!("r{n}"), &spec);
        assert_eq!(ran.code, 0, "run {n}: {ran:#?}");
        let below = std::fs::read_dir(root.join("data")).unwrap().count();
        assert_eq!(below, 0, "run {n} wrote below the volume");
    }
    let list = h.spec(
        &root,
        &["/bin/ls", "/data/open"],
        &[required(&disk, "/data")],
    );
    let ran = h.run("list", &list);
    let there = ran.console.split_whitespace();
    let runs = there.filter(|w| w.parse::<usize>().is_ok()).count();
    assert_eq!(runs, RUNS - 1, "{ran:#?}");
}

#[test]
#[ignore = "boots microVMs"]
fn a_disk_that_cannot_be_used_stops_the_start() {
    let h = Host::start("bad");
    let root = h.root("root");
    // It would say so in the root if it ran.
    let program = ["/bin/touch", "/ran"];
    let run = |name: &str, mount: MountSpec| h.run(name, &h.spec(&root, &program, &[mount]));

    let broken = h.dir.join("disks/broken/disk.raw");
    std::fs::create_dir_all(broken.parent().unwrap()).unwrap();
    File::create(&broken).unwrap().set_len(64 * MIB).unwrap();
    for readonly in [false, true] {
        let mount = MountSpec {
            readonly,
            ..required(&broken, "/data")
        };
        let ran = run(&format!("broken-{readonly}"), mount);
        assert!(ran.refused().contains("the volume at /data"), "{ran:#?}");
    }

    let missing = h.dir.join("disks/broken/none.raw");
    let ran = run("missing", required(&missing, "/data"));
    assert!(ran.refused().contains("none.raw"), "{ran:#?}");

    // Another writer, by the lock beside the disk.
    let disk = h.disk("d");
    let lock = File::create(disk.with_file_name("disk.lock")).unwrap();
    lock.try_lock().unwrap();
    let ran = run("locked", required(&disk, "/data"));
    assert!(
        ran.refused().contains("in use by another sandbox"),
        "{ran:#?}"
    );
    drop(lock);
    // One that nothing can lock.
    std::fs::remove_file(disk.with_file_name("disk.lock")).unwrap();
    std::fs::create_dir(disk.with_file_name("disk.lock")).unwrap();
    let ran = run("lockless", required(&disk, "/data"));
    assert!(ran.refused().contains("cannot be locked"), "{ran:#?}");
    std::fs::remove_dir(disk.with_file_name("disk.lock")).unwrap();

    // Its place is taken, by something that is not the runtime's to move.
    std::fs::write(root.join("taken"), "mine").unwrap();
    let ran = run("taken", required(&disk, "/taken"));
    assert!(ran.refused().contains("the volume at /taken"), "{ran:#?}");
    assert_eq!(std::fs::read(root.join("taken")).unwrap(), b"mine");
    let ran = run("agent", required(&disk, "/agent"));
    assert!(
        ran.refused().contains("would hide the guest agent"),
        "{ran:#?}"
    );

    assert!(!root.join("ran").exists(), "a program ran without its disk");
    // Nothing of that stays: the same disk works.
    let ran = run("good", required(&disk, "/data"));
    assert_eq!(ran.code, 0, "{ran:#?}");
    assert!(root.join("ran").exists());

    // Two running sandboxes, not only a lock of the test's.
    let sleep = h.spec(&root, &["/bin/sleep", "600"], &[required(&disk, "/data")]);
    let holds = h.client.create(SandboxSpec {
        name: Some("holds".into()),
        ..serde_json::from_value(sleep).unwrap()
    });
    let holds = holds.expect("create");
    let ran = run("second", required(&disk, "/data"));
    assert!(
        ran.refused().contains("in use by another sandbox"),
        "{ran:#?}"
    );
    end(&holds);
}

/// All that a program can see of how it was started.
const FACTS: &str = r#"
env | grep -v '^KRUN_EXTRA_MOUNTS=\|^NANOSB_MOUNTS=' | sort
id; pwd; umask; tty
cat /proc/$$/limits
grep -E '^(Name|PPid|Uid|Gid|Groups|Sig|Shd|Cap|NoNew|Seccomp)' /proc/$$/status | grep -v SigQ
# Its group, session, terminal and the terminal's group.
sed 's/.*) //' /proc/$$/stat | cut -d' ' -f 3-6 | sed "s/\b$$\b/self/g"
for fd in /proc/$$/fd/*; do echo "${fd##*/} $(readlink $fd | sed 's/\[[0-9]*\]/[N]/')"; done
echo "children: $(ps -o ppid | grep -c "^ *$$\$")"
for a in "$@"; do echo "<$a>"; done
echo to-stderr >&2
exit 37
"#;

#[test]
#[ignore = "boots microVMs"]
fn a_program_is_started_as_without_a_disk() {
    let h = Host::start("same");
    let (root, disk) = (h.root("root"), h.disk("d"));
    let put = |name: &str, body: &str| {
        use std::os::unix::fs::PermissionsExt;
        std::fs::write(root.join(name), body).unwrap();
        let mode = PermissionsExt::from_mode(0o755);
        std::fs::set_permissions(root.join(name), mode).unwrap();
    };
    put("bin/facts", FACTS);
    put("bin/no-shebang", "echo ran-by $0 $1; exit 5");
    let mut runs = 0;
    let mut both = |what: &str, change: Change, command: &[&str]| {
        let [without, with] = [&[][..], &[required(&disk, "/data")]].map(|mounts| {
            let mut spec = h.spec(&root, command, mounts);
            change(&mut spec);
            runs += 1;
            h.run(&format!("s{runs}"), &spec)
        });
        assert_eq!(without.code, with.code, "{what}: {without:#?}\n{with:#?}");
        for field in ["state", "workload_ended", "exit_code"] {
            let (a, b) = (&without.state[field], &with.state[field]);
            assert_eq!(a, b, "{what}: {field}\n{without:#?}\n{with:#?}");
        }
        (without, with)
    };
    let facts = ["/bin/sh", "/bin/facts", "a b", "c", "it's"];
    let none = |_: &mut serde_json::Value| {};
    let settings = |spec: &mut serde_json::Value| {
        spec["env"] = serde_json::json!({ "A": "1 2", "HOME": "/of/the/spec", "SECRET": "x" });
        // For the agent alone.
        spec["env"]["NANOSB_DOCKER_AUTH"] = "[]".into();
        spec["workdir"] = "/work/dir".into();
        spec["hostname"] = "box".into();
        spec["rlimits"] = serde_json::json!([{ "resource": "nofile", "soft": 500, "hard": 600 }]);
    };
    let user = |user: &'static str| {
        move |spec: &mut serde_json::Value| {
            settings(spec);
            spec["user"] = user.into();
        }
    };
    let (ids, uid, named) = (user("1000:1001"), user("1234"), user("guest"));
    let new = user("somebody");
    let cases: [(&str, Change); 6] = [
        ("plain", &none),
        ("settings", &settings),
        ("uid and gid", &ids),
        ("uid", &uid),
        ("a user of the image", &named),
        ("a user that is made", &new),
    ];
    for (what, change) in cases {
        let (without, with) = both(what, change, &facts);
        assert_eq!(with.code, 37, "{what}: {with:#?}");
        let said = |ran: &Ran| {
            // Two streams: the order between them is by chance.
            let mut lines: Vec<_> = ran.console.lines().map(String::from).collect();
            lines.sort();
            lines
        };
        // So nothing of the boot's is in it either.
        assert_eq!(said(&without), said(&with), "{what}");
        assert!(said(&with).iter().any(|l| l == "to-stderr"), "{with:#?}");
        assert!(!with.console.contains("DOCKER_AUTH"), "{with:#?}");
    }

    // The agent sets the host name, here before the program and not beside it.
    let mut named = h.spec(&root, &["/bin/hostname"], &[required(&disk, "/data")]);
    named["hostname"] = "box".into();
    let ran = h.run("hostname", &named);
    assert!(ran.console.lines().any(|l| l == "box"), "{ran:#?}");

    for (signal, code) in [("KILL", 137), ("TERM", 143), ("SEGV", 139)] {
        let script = format!("kill -{signal} $$; sleep 5");
        let (_, with) = both(signal, &none, &["/bin/sh", "-c", &script]);
        assert_eq!(with.code, code, "{signal}: {with:#?}");
    }
    for (program, code) in [("no-shebang", 5), ("/bin/no-shebang", 5)] {
        let (without, with) = both(program, &none, &[program, "x"]);
        assert_eq!(with.code, code, "{program}: {with:#?}");
        let line = "ran-by /bin/no-shebang x";
        for ran in [without, with] {
            assert!(ran.console.contains(line), "{program}: {ran:#?}");
        }
    }
    // Neither runs. (Without a disk the agent may answer first, and it counts as run.)
    for (program, code) in [("/no/such", 127), ("/etc/passwd", 126)] {
        let ran = h.run(
            &format!("n{code}"),
            &h.spec(&root, &[program], &[required(&disk, "/data")]),
        );
        let why = ran.refused();
        assert!(why.contains(&format!("(code {code})")), "{ran:#?}");
    }
}

fn required_home(h: &Host, name: &str, disk: &Path) -> SandboxBuilder {
    SandboxBuilder::new(image())
        .name(name)
        .cpus(1)
        .memory_mb(512)
        .user("developer")
        .workdir(HOME)
        .mount(
            h.dir.join("share").to_str().unwrap(),
            format!("{HOME}/share/x"),
        )
        .mount_spec(required(disk, HOME))
}

/// A home on a disk, in a sandbox of an image: with a command and with the agent alone.
#[test]
#[ignore = "boots microVMs"]
fn a_home_goes_from_sandbox_to_sandbox() {
    let h = Host::start("home");
    assert!(h.client.supports(Capability::RequiredDisks));
    let disk = h.disk("d");
    std::fs::create_dir(h.dir.join("share")).unwrap();
    std::fs::write(h.dir.join("share/hosts"), "host").unwrap();

    // What the image has there comes with it, and its owner.
    let one = required_home(&h, "one", &disk)
        .command(
            "/bin/sh",
            &["-c", "echo $HOME $(pwd) $(id -un) > first; exec sleep 600"],
        )
        .patch(nanosb_protocol::RootfsPatch::Text {
            path: format!("{HOME}/.profile"),
            content: "of-the-image".into(),
            mode: Some(0o600),
        });
    let one = h.client.create_with(one).expect("create");
    let seen = sh(
        &one,
        "cat ~developer/first; stat -c '%U %a' ~developer/.profile ~developer/first; \
         cat ~developer/.profile ~developer/share/x/hosts; id -u",
    );
    let first = format!("{HOME} {HOME} developer\ndeveloper 600\ndeveloper 644\nof-the-imagehost0");
    assert_eq!(seen, first);
    let mounted = "mount | grep -c ' /home/developer type ext4 .*nosuid,nodev'";
    assert_eq!(sh(&one, mounted), "1");
    end(&one);

    // The agent alone: its sessions are the user's, as without the disk.
    let two = required_home(&h, "two", &disk);
    let two = h.client.create_with(two).expect("create");
    let seen = "id -un; pwd; echo $HOME; cat first share/x/hosts; echo more >> first";
    let said = format!("developer\n{HOME}\n{HOME}\n{HOME} {HOME} developer\nhost");
    assert_eq!(sh(&two, seen), said);
    // It can be started again.
    two.stop(false).unwrap();
    two.wait_until_stopped(Duration::from_secs(60)).unwrap();
    two.start().unwrap();
    assert_eq!(sh(&two, "tail -n1 first"), "more");
    // Its VM crashes: what was synced is there.
    sh(&two, "echo synced > second; sync; echo more > third");
    let state = std::fs::read(h.dir.join("sandboxes/two/state.json")).unwrap();
    let state: serde_json::Value = serde_json::from_slice(&state).unwrap();
    let vm = state["pid"].as_i64().expect("the VM's pid") as i32;
    let force = nanosb_platform::process::StopKind::Force;
    nanosb_platform::process::terminate(vm, force).unwrap();
    two.wait_until_stopped(Duration::from_secs(60)).unwrap();
    two.remove(true).unwrap();

    // Its journal is needed now, which a reader cannot use.
    let mut reader = required(&disk, "/home2");
    reader.readonly = true;
    let read = |name: &str| {
        let sb = SandboxBuilder::new(image()).name(name).cpus(1);
        h.client
            .create_with(sb.memory_mb(512).mount_spec(reader.clone()))
    };
    let e = read("three").map(drop).unwrap_err().to_string();
    assert!(e.contains("not closed cleanly"), "{e}");
    let four = h.client.create_with(required_home(&h, "four", &disk));
    let four = four.expect("create");
    assert_eq!(sh(&four, "cat second"), "synced");
    end(&four);
    // Two readers at a time, and no writer beside them.
    let five = read("five").expect("a reader");
    let six = read("six").expect("another reader");
    for sb in [&five, &six] {
        assert_eq!(sh(sb, "cat /home2/second"), "synced");
        assert_eq!(sh(sb, "touch /home2/x 2>/dev/null || echo no"), "no");
    }
    let seven = h.client.create_with(required_home(&h, "seven", &disk));
    let e = seven.map(drop).unwrap_err().to_string();
    assert!(e.contains("in use by"), "{e}");
    end(&five);
    end(&six);

    // The home of another computer, whose user has another number: it is this user's here,
    // and the disk keeps the number. What is root's there gives nobody root.
    let other = |name: &str| {
        let home = required_home(&h, name, &disk).user("4321:4321").home(HOME);
        h.client.create_with(home).expect("create")
    };
    let eight = other("eight");
    let as_user =
        "id -u; cat second; echo moved >> second; echo new > new; stat -c %u . second new";
    assert_eq!(sh(&eight, as_user), "4321\nsynced\n4321\n4321\n4321");
    end(&eight);
    let nine = h.client.create_with(required_home(&h, "nine", &disk));
    let nine = nine.expect("create");
    let same = "test $(stat -c %u new) = $(id -u) && tail -n1 second && rm new && echo gone";
    assert_eq!(sh(&nine, same), "moved\ngone");
    end(&nine);

    // Beside it a volume of a third computer, at another place.
    let third = h.disk("third");
    let owned = |name: &str, script: &str| {
        let sb = SandboxBuilder::new(image()).name(name).cpus(1);
        let sb = sb.memory_mb(512).mount_spec(required(&third, "/v"));
        let sb = h.client.create_with(sb).expect("create");
        let said = sh(&sb, script);
        end(&sb);
        said
    };
    owned("third1", "echo theirs > /v/file; chown -R 1234:1234 /v");
    let both = required_home(&h, "both", &disk).mount_spec(required(&third, "/v"));
    let both = h.client.create_with(both).expect("create");
    let script = "tail -n1 second; cat /v/file; echo ours > /v/file && touch /v/new && echo wrote";
    assert_eq!(sh(&both, script), "moved\ntheirs\nwrote");
    end(&both);
    let owners = "cat /v/file; stat -c %u /v /v/file /v/new";
    assert_eq!(owned("third2", owners), "ours\n1234\n1234\n1234");

    // Root's home is given to nobody.
    let ten = SandboxBuilder::new(image()).name("ten").cpus(1);
    let ten = h
        .client
        .create_with(ten.memory_mb(512).mount_spec(required(&disk, "/v")));
    let ten = ten.expect("create");
    sh(&ten, "chown 0:0 /v");
    end(&ten);
    let e = h.client.create_with(required_home(&h, "eleven", &disk));
    let e = e.map(drop).unwrap_err().to_string();
    assert!(e.contains("it belongs to the user id 0"), "{e}");
}

/// A shared volume on a folder root, also with `nanosb run` and no exec channel.
#[test]
#[ignore = "boots microVMs"]
fn a_shared_volume_works_on_a_folder_root() {
    let h = Host::start("vol");
    let made = VolumeBuilder::shared("v", 64 * MIB).build();
    h.client.volume_create(made).unwrap();
    for (n, exec) in [(1, &["--exec"][..]), (2, &[]), (3, &[])] {
        let script = format!(
            "test $(cat /v/log 2>/dev/null | wc -l) = {} && echo {n} >> /v/log && exit 7",
            n - 1
        );
        let out = h
            .nanosb()
            .args(["run", "--name", &format!("run{n}"), "--cpus", "1"])
            .args(["--memory", "512", "--volume", "v:/v"])
            .args(exec)
            .args([&image(), "/bin/sh", "-c", &script])
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(7), "run {n}: {out:?}");
    }
    let versions = h.client.volume_checkpoints("v").unwrap();
    assert!(!versions.is_empty(), "nothing was saved");
}

/// With Docker the agent runs dockerd beside the program, or beside a placeholder.
#[test]
#[ignore = "boots microVMs"]
fn a_disk_and_docker_work_together() {
    let h = Host::start("dock");
    let disk = h.disk("d");
    let image = live_common::docker_image();
    live_common::images::pull_once(&image, |i| match h.nanosb().args(["pull", i]).status() {
        Ok(s) if s.success() => Ok(()),
        other => Err(format!("{other:?}")),
    });
    let create = |name: &str, command: Option<&str>| -> Sandbox {
        let mut spec = SandboxSpec::new(&image);
        spec.name = Some(name.into());
        (spec.cpus, spec.memory_mb) = (Some(2), Some(3072));
        spec.pull_policy = PullPolicy::Missing;
        spec.docker = Some(DockerConfig {
            enabled: true,
            data_size_bytes: 2 << 30,
            ..Default::default()
        });
        spec.user = Some("developer".into());
        spec.mounts = vec![required(&disk, "/data")];
        if let Some(script) = command {
            spec.command = Some("/bin/sh".into());
            spec.command_args = vec!["-c".into(), script.into()];
        }
        live_common::create_sandbox(&h.client, spec)
    };
    let one = create(
        "one",
        Some("echo $DOCKER_HOST > /data/first; exec sleep 600"),
    );
    let ready = Duration::from_secs(120);
    live_common::wait_for_docker_state(&one, DockerState::Ready, ready);
    assert_eq!(
        sh(&one, "stat -c %U /data/first; docker ps -q | wc -l"),
        "developer\n0"
    );
    end(&one);
    let two = create("two", None);
    live_common::wait_for_docker_state(&two, DockerState::Ready, ready);
    assert!(sh(&two, "cat /data/first").starts_with("unix://"));
    end(&two);
}
