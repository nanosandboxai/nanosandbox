//! A volume that is a sandbox's home gets no sign-in, with real microVMs, on macOS (HVF)
//! and Linux (KVM), on a disk root and on a folder root as the containerd shim has one.
//! Made-up sign-ins of every agent and tool of the table are written, plainly and by
//! rename: none is on the volume's disk or in a saved version, all are there after a
//! restart, and none is in the next sandbox. Conversations and other files are.
//!
//!   (build and codesign `nanosb` and `nanosb-runtime` as for `unix_disk_live`)
//!   NANOSB_RUNTIME_BIN=target/release/nanosb-runtime \
//!     cargo test -p nanosb-cli --test home_sign_ins_live -- --ignored --nocapture
//!
//! `nanosb` is `NANOSB_CLI`, else beside `NANOSB_RUNTIME_BIN`. Needs libkrun +
//! libkrunfw, gvproxy, the exec agent and internet access (image pull). Everything
//! lies in a `NANOSB_HOME` of its own, which `NANOSB_TEST_KEEP=1` keeps.
#![cfg(unix)]

use std::os::unix::fs::FileExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::time::{Duration, Instant};

use nanosb_client::protocol::{MountSpec, RootfsKind, RootfsSpec};
use nanosb_client::{Sandbox, SandboxBuilder, SandboxClient, VolumeBuilder};
use sandbox::deploy::{all_conversations, kept_out};

const HOME: &str = "/home/developer";
const TOKEN: &str = "NSB-MADE-UP-TOKEN";
const EARLIER: &str = "NSB-MADE-UP-EARLIER";
const TALK: &str = "NSB-MADE-UP-TALK";

struct Host {
    helper: Child,
    dir: PathBuf,
    client: SandboxClient,
    /// A folder of the host's that is the root of every sandbox but the first ones, as
    /// containerd gives one to the shim. Each has a copy.
    root: Option<PathBuf>,
}

impl Host {
    /// `folder`: images are unpacked into folders, which are the roots.
    fn start(tag: &str, folder: bool) -> Host {
        // Short: the socket paths must fit a sockaddr_un.
        let dir = PathBuf::from(format!("/tmp/nsbi-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let socket = dir.join("helper.sock");
        let mut helper = Command::new(runtime_bin());
        helper.env("NANOSB_HOME", &dir).args(["serve", "--socket"]);
        if folder {
            helper.env("NANOSB_OCI_ROOTFS", "dir");
        }
        let helper = helper.arg(&socket).spawn().expect("spawn nanosb-runtime");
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
            root: None,
        }
    }

    fn builder(&self, name: &str, mount: MountSpec) -> SandboxBuilder {
        SandboxBuilder::new("library/alpine:latest")
            .name(name)
            .cpus(1)
            .memory_mb(512)
            .mount_spec(mount)
    }

    fn sandbox(&self, name: &str, mount: MountSpec) -> Sandbox {
        let b = self.builder(name, mount);
        let b = match &self.root {
            None => b.user("developer"),
            Some(root) => {
                let own = self.dir.join(format!("root-{name}"));
                let copied = Command::new("cp").arg("-R").arg(root).arg(&own).status();
                assert!(copied.unwrap().success());
                b.user("1000:1000").home(HOME).rootfs(RootfsSpec {
                    kind: RootfsKind::LocalDir,
                    path: Some(own.to_str().unwrap().into()),
                    fstype: None,
                    format: None,
                    read_only: false,
                })
            }
        };
        self.client.create_with(b).expect("create")
    }

    /// Have the files of the image in a folder of the host's from now on.
    fn own_root(&mut self) {
        let root = self.dir.join("root");
        std::fs::create_dir(&root).unwrap();
        let out = MountSpec::bind(root.to_str().unwrap(), "/out");
        let from = self.builder("image", out);
        let from = self.client.create_with(from).expect("create");
        let copy = "cd / && cp -a bin sbin lib usr etc /out && mkdir -p /out/home/developer \
                    /out/tmp /out/run /out/proc /out/sys /out/dev /out/root /out/var";
        let done = from.exec("sh", &["-c", copy]).unwrap();
        assert_eq!(done.exit_code, 0, "{}", done.stderr);
        stop(&from);
        self.root = Some(root);
    }

    /// `nanosb volume secrets` of the volume `name`.
    fn secrets(&self, name: &str) -> String {
        let bin = std::env::var_os("NANOSB_CLI").map(PathBuf::from);
        let bin = bin.unwrap_or_else(|| runtime_bin().with_file_name("nanosb"));
        let mut cmd = Command::new(bin);
        let cmd = cmd.env("NANOSB_HOME", &self.dir);
        let out = cmd.args(["volume", "secrets", name]).output().unwrap();
        assert!(out.status.success(), "{out:?}");
        String::from_utf8_lossy(&out.stdout).into_owned()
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

fn runtime_bin() -> PathBuf {
    let bin = std::env::var_os("NANOSB_RUNTIME_BIN").expect("NANOSB_RUNTIME_BIN");
    PathBuf::from(bin).canonicalize().unwrap()
}

fn sh(sb: &Sandbox, script: &str) -> String {
    let mut req = nanosb_protocol::ExecRequest::new(script);
    req.name = Some(sb.name().to_string());
    req.shell = true;
    req.workload_user = true;
    let out = sb.exec_with(req).expect("exec");
    assert_eq!(out.exit_code, 0, "{script}: {}{}", out.stdout, out.stderr);
    out.stdout.trim().to_string()
}

fn stop(sb: &Sandbox) {
    sb.stop(false).unwrap();
    sb.wait_until_stopped(Duration::from_secs(60)).unwrap();
}

/// How often `what` is in the file. Holes are not read.
fn count(file: &Path, what: &str) -> usize {
    let f = std::fs::File::open(file).unwrap();
    let mut n = 0;
    for (start, len) in nanosb_platform::sparse::data_ranges(file).unwrap() {
        let mut part = vec![0; len as usize];
        f.read_exact_at(&mut part, start).unwrap();
        let found = part.windows(what.len());
        n += found.filter(|w| *w == what.as_bytes()).count();
    }
    n
}

/// A sandbox with the volume `home` as its home writes, restarts and is followed by
/// another one. `images` are the disk and its versions at the end.
///
/// `root_stays`: a start of a sandbox that ran has its root again. An image that is
/// unpacked into a folder is a new one at each start.
fn no_sign_in_gets_in(
    h: &Host,
    home: &MountSpec,
    root_stays: bool,
    images: &dyn Fn() -> Vec<PathBuf>,
) {
    let (out, talks) = (kept_out().join(" "), all_conversations().join(" "));
    // A sign-in from before the volume was a home: covered, and still on the disk.
    let elsewhere = MountSpec {
        guest_path: "/v".into(),
        ..home.clone()
    };
    let before = h.sandbox("before", elsewhere);
    let write = format!("mkdir /v/.aws && echo {EARLIER} > /v/.aws/credentials && sync");
    sh(&before, &write);
    stop(&before);

    let one = h.sandbox("one", home.clone());
    assert_eq!(
        sh(&one, "ls -A ~/.aws"),
        "",
        "the one from before is covered"
    );
    assert_eq!(
        sh(&one, "echo $CLAUDE_CONFIG_DIR"),
        format!("{HOME}/.claude")
    );
    let write = format!(
        "cd ~ && for d in {out}; do \
           echo {TOKEN} > $d/plain && echo {TOKEN}-old > $d/renewed && \
           echo {TOKEN}-new > $d/being-written && mv $d/being-written $d/renewed || exit 1; done; \
         for d in {talks}; do mkdir -p $d/sub && echo {TALK} > $d/sub/talk || exit 1; done; \
         mkdir -p shop .config/app && echo kept > shop/file && echo kept > .config/app/settings; \
         stat -c %a .ssh; sync"
    );
    assert_eq!(sh(&one, &write), "700", "ssh wants its folder like that");

    let has = |sb: &Sandbox, sign_ins: usize| {
        let count = |what: &str| format!("grep -rl {what} ~ 2>/dev/null | wc -l");
        let seen = sh(sb, &format!("{}; {}", count(TOKEN), count(TALK)));
        assert_eq!(seen, format!("{sign_ins}\n{}", all_conversations().len()));
        let kept = sh(sb, "cat ~/shop/file ~/.config/app/settings");
        assert_eq!(kept, "kept\nkept");
    };
    has(&one, 2 * kept_out().len());
    // Another start of the same sandbox has its sign-ins, as it has its root.
    stop(&one);
    one.start().unwrap();
    if root_stays {
        has(&one, 2 * kept_out().len());
        assert_eq!(sh(&one, "sort -u ~/.aws/renewed"), format!("{TOKEN}-new"));
    } else {
        has(&one, 0);
    }
    stop(&one);

    let two = h.sandbox("two", home.clone());
    has(&two, 0);
    stop(&two);
    let images = images();
    for image in &images {
        assert_eq!(count(image, TOKEN), 0, "{}", image.display());
    }
    // The search finds what is there.
    let disk = images.last().unwrap();
    assert!(count(disk, TALK) >= all_conversations().len());
    assert!(count(disk, EARLIER) > 0);
    eprintln!(
        "{} folders kept out, {} with conversations, {} images searched",
        kept_out().len(),
        all_conversations().len(),
        images.len()
    );
}

fn a_shared_volume(h: &Host, root_stays: bool) {
    h.client
        .volume_create(VolumeBuilder::shared("home", 128 << 20).build())
        .unwrap();
    let dir = h.dir.join("volumes/home");
    let images = || {
        let saved = std::fs::read_dir(dir.join("checkpoints")).unwrap();
        let saved = saved.map(|e| e.unwrap().path());
        let mut all: Vec<_> = saved
            .filter(|p| p.extension().is_some_and(|e| e == "raw"))
            .collect();
        assert!(!all.is_empty(), "nothing was saved");
        all.push(dir.join("disk.raw"));
        all
    };
    let home = MountSpec::volume("home", HOME, false);
    no_sign_in_gets_in(h, &home, root_stays, &images);
}

#[test]
#[ignore = "boots microVMs"]
fn a_home_volume_has_no_sign_in() {
    let h = Host::start("disk", false);
    a_shared_volume(&h, true);
    let listed = h.secrets("home");
    assert!(listed.contains(".aws/credentials"), "{listed}");

    // A link that somebody left in the volume has nothing mounted elsewhere.
    let links = h.sandbox("links", MountSpec::volume("home", "/v", false));
    sh(&links, "rmdir /v/.kube && ln -s /etc /v/.kube && sync");
    stop(&links);
    let b = h.builder("refused", MountSpec::volume("home", HOME, false));
    let b = b.user("developer");
    let e = h.client.create_with(b).map(drop).unwrap_err().to_string();
    assert!(e.contains(".kube") && e.contains("a link"), "{e}");
}

#[test]
#[ignore = "boots microVMs"]
fn a_home_volume_on_a_folder_root_has_no_sign_in() {
    a_shared_volume(&Host::start("folder", true), false);
}

/// As the containerd shim does it: a home by the path of its disk, which nobody saves, and
/// a folder of the host's as the root.
#[test]
#[ignore = "boots microVMs"]
fn a_required_disk_as_a_home_has_no_sign_in() {
    let mut h = Host::start("req", true);
    h.own_root();
    let made = VolumeBuilder::shared("made", 128 << 20).build();
    let made = h.client.volume_create(made).unwrap();
    let folder = h.dir.join("disks");
    std::fs::create_dir(&folder).unwrap();
    let disk = folder.join("disk.raw");
    std::fs::copy(made.disk_image.unwrap(), &disk).unwrap();
    let home = MountSpec {
        disk_image: Some("raw".into()),
        fstype: Some("ext4".into()),
        options: ["discard", "nodev", "nosuid"].map(String::from).into(),
        required: true,
        ..MountSpec::bind(disk.to_str().unwrap(), HOME)
    };
    no_sign_in_gets_in(&h, &home, true, &|| vec![disk.clone()]);
}
