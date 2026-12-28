//! Sharing volumes with the real API of nanosandboxai/cloud and the real sync process
//! (`nanosb __volume-sync`): two devices, one volume, and what happens when both change it.
//!
//!   cargo build --release -p nanosb-cli   # and codesign it, as for `unix_disk_live`
//!   NANOSB_CLOUD_API=<checkout of nanosandboxai/cloud>/api \
//!   NANOSB_BINARY_PATH="$PWD/target/release/nanosb" \
//!     cargo test -p nanosb-volume-sync --test cloud_live -- --ignored --nocapture
//!
//! Needs Docker, Go, OpenSSL, and what a microVM needs (`NANOSB_RUNTIME_DIR`). It runs on
//! macOS: the test makes a keychain of its own in a home folder of its own. It starts a
//! Postgres and an Azurite, and removes them. `cloud_api/main.go` says which two parts of
//! Azure are replaced.
#![cfg(target_os = "macos")]

use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use nanosb_host::shared_volumes::SharedVolume;
use nanosb_host::sharing::{Link, Sharing};
use nanosb_host::volumes::{volumes_in, VolumeRegistry};
use nanosb_protocol::VolumeSpec;
use nanosb_volume_sync::client::{self, Ask};
use nanosb_volume_sync::cloud::UserSession;
use nanosb_volume_sync::secret::Secret;
use nanosb_volume_sync::transfer::wait_for_push;

const MIB: usize = 1 << 20;
const DISK: u64 = 256 << 20;

/// Docker finds its server through the home folder, which this test changes for itself.
fn docker() -> Command {
    static HOME: OnceLock<Option<std::ffi::OsString>> = OnceLock::new();
    let mut docker = Command::new("docker");
    if let Some(home) = HOME.get_or_init(|| std::env::var_os("HOME")) {
        docker.env("HOME", home);
    }
    docker
}

/// Run a program to its end, and return what it printed.
fn run(command: &mut Command) -> String {
    let out = command
        .output()
        .unwrap_or_else(|e| panic!("{command:?}: {e}"));
    let said = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{command:?}: {said}");
    String::from_utf8(out.stdout).unwrap().trim().to_string()
}

struct Container(String);

impl Container {
    fn start(port: u16, options: &[&str], image_and_command: &[&str]) -> (Self, String) {
        let mut start = docker();
        start.args(["run", "-d", "--rm", "-p", &format!("127.0.0.1::{port}")]);
        let id = run(start.args(options).args(image_and_command));
        let this = Container(id);
        let at = run(docker().args(["port", &this.0, &port.to_string()]));
        (this, at.lines().next().unwrap().to_string())
    }
}

impl Drop for Container {
    fn drop(&mut self) {
        let _ = docker().args(["rm", "-f", &self.0]).output();
    }
}

struct Cloud {
    url: String,
    dir: PathBuf,
    api: Child,
    _containers: [Container; 2],
}

impl Drop for Cloud {
    fn drop(&mut self) {
        let _ = self.api.kill();
        let _ = self.api.wait();
        if std::env::var_os("NANOSB_TEST_KEEP").is_none() {
            let _ = fs::remove_dir_all(&self.dir);
        }
    }
}

/// A certificate for the storage, and the authority that the sync process trusts.
fn certificates(dir: &Path, host: &str) {
    let openssl = |args: &str| {
        run(Command::new("openssl")
            .current_dir(dir)
            .args(args.split(' ')))
    };
    fs::write(
        dir.join("ext"),
        format!("subjectAltName=DNS:{host}\nextendedKeyUsage=serverAuth\n"),
    )
    .unwrap();
    openssl("req -x509 -newkey rsa:2048 -nodes -keyout ca.key -out ca.pem -days 2 -subj /CN=test -addext basicConstraints=critical,CA:TRUE");
    openssl("req -newkey rsa:2048 -nodes -keyout key.pem -out req.pem -subj /CN=storage");
    openssl("x509 -req -in req.pem -CA ca.pem -CAkey ca.key -CAcreateserial -out cert.pem -days 2 -extfile ext");
}

/// The keychain of this test: a file of its own, which goes with the folder. It is always
/// named by its whole path, and never "login": `security` can take a bare name for the
/// keychain of the user who runs the test.
fn keychain(dir: &Path) -> PathBuf {
    dir.join("home/nsbs-test.keychain-db")
}

/// A home folder whose default keychain is that of this test. Which one is the default is
/// written under `HOME`, so nothing changes for the user.
fn own_keychain(dir: &Path) {
    let home = dir.join("home");
    fs::create_dir_all(home.join("Library/Preferences")).unwrap();
    let file = keychain(dir);
    let security = |args: &[&str]| {
        run(Command::new("security")
            .env("HOME", &home)
            .args(args)
            .arg(&file))
    };
    // It is unlocked when it is made.
    security(&["create-keychain", "-p", "test"]);
    security(&["set-keychain-settings"]);
    security(&["default-keychain", "-s"]);
    let default = run(Command::new("security")
        .env("HOME", &home)
        .arg("default-keychain"));
    assert_eq!(default.trim_matches('"'), file.to_str().unwrap());
    std::env::set_var("HOME", &home);
}

impl Cloud {
    fn start() -> Self {
        let dir = PathBuf::from(format!("/private/tmp/nsbs-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let api = PathBuf::from(std::env::var_os("NANOSB_CLOUD_API").expect("NANOSB_CLOUD_API"));
        let api = api.canonicalize().unwrap();
        let host = "devstoreaccount1.blob.localhost";
        certificates(&dir, host);

        let main = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/cloud_api/main.go");
        let mut replace = serde_json::Map::new();
        let place = api.join("cmd/synctest/main.go");
        replace.insert(
            place.to_str().unwrap().into(),
            main.to_str().unwrap().into(),
        );
        let overlay = serde_json::json!({ "Replace": replace }).to_string();
        fs::write(dir.join("overlay.json"), overlay).unwrap();
        run(Command::new("go")
            .current_dir(&api)
            .args(["build", "-overlay"])
            .arg(dir.join("overlay.json"))
            .arg("-o")
            .arg(dir.join("api"))
            .arg("./cmd/synctest"));

        let (postgres, db) = Container::start(
            5432,
            &["-e", "POSTGRES_PASSWORD=test"],
            &["postgres:17-alpine"],
        );
        let certs = format!("{}:/certs:ro", dir.display());
        let (azurite, storage) = Container::start(
            10000,
            &["-v", &certs],
            &[
                "mcr.microsoft.com/azure-storage/azurite:latest",
                "azurite-blob",
                "--blobHost",
                "0.0.0.0",
                "--oauth",
                "basic",
                "--cert",
                "/certs/cert.pem",
                "--key",
                "/certs/key.pem",
                "--skipApiVersionCheck",
                "--inMemoryPersistence",
            ],
        );
        // Ready when it answers over the network, after its own restart.
        let until = Instant::now() + Duration::from_secs(60);
        let ready = || {
            let args = ["exec", &postgres.0, "pg_isready", "-h", "127.0.0.1"];
            let out = docker().args(args).output().unwrap();
            out.status.success()
        };
        while !ready() {
            assert!(Instant::now() < until, "Postgres did not start");
            std::thread::sleep(Duration::from_millis(200));
        }
        // Go needed the real home; what follows must not see it.
        own_keychain(&dir);
        let port = storage.rsplit(':').next().unwrap();
        let mut server = Command::new(dir.join("api"))
            .current_dir(&api)
            .env(
                "DATABASE_URL",
                format!("postgres://postgres:test@{db}/postgres?sslmode=disable"),
            )
            .env("AZURITE_ADDRESS", &storage)
            .env("STORAGE_URL", format!("https://{host}:{port}"))
            .stdout(Stdio::piped())
            .stderr(File::create(dir.join("api.log")).unwrap())
            .spawn()
            .unwrap();
        let mut url = String::new();
        let out = server.stdout.take().unwrap();
        BufReader::new(out).read_line(&mut url).unwrap();
        let log = fs::read_to_string(dir.join("api.log")).unwrap();
        assert!(!url.trim().is_empty(), "the API did not start: {log}");

        // Beside the authorities of the system: one test pulls an image.
        let mut trusted = fs::read("/etc/ssl/cert.pem").unwrap();
        trusted.extend(fs::read(dir.join("ca.pem")).unwrap());
        fs::write(dir.join("trusted.pem"), trusted).unwrap();
        std::env::set_var("SSL_CERT_FILE", dir.join("trusted.pem"));
        Cloud {
            url: url.trim().into(),
            dir,
            api: server,
            _containers: [postgres, azurite],
        }
    }

    /// Ask what only the test server has.
    fn test(&self, what: &str) -> String {
        let url = format!("{}/test/{what}", self.url);
        run(Command::new("curl").args(["-sf", "-X", "POST", &url]))
    }

    fn sign_in(&self, user: &str) -> UserSession {
        let answer = self.test(&format!("sign-in?name={user}"));
        UserSession {
            cookie: Secret::new(serde_json::from_str(&answer).unwrap()),
        }
    }

    fn device(&self, session: &UserSession, name: &str) -> Device {
        // Short: the path of a sandbox's socket must fit a sockaddr_un.
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let n = NEXT.fetch_add(1, Ordering::SeqCst);
        let home = self.dir.join(format!("{name}{n}"));
        fs::create_dir(&home).unwrap();
        client::register(&home, &self.url, session, name).unwrap();
        assert!(
            !Sharing::load(&home).unwrap().on,
            "registered is not shared"
        );
        client::switch(&home, true).unwrap();
        Device::at(home)
    }
}

/// One test, so that the API and its containers are started once and always removed.
#[test]
#[ignore = "runs the cloud's API and boots microVMs"]
fn volumes_are_shared_with_the_cloud() {
    let cloud = Cloud::start();
    let check = |what: &str, check: fn(&Cloud)| {
        let began = Instant::now();
        check(&cloud);
        eprintln!("{what}: ok, {:.1} s", began.elapsed().as_secs_f32());
    };
    check(
        "there and back",
        a_volume_goes_from_device_to_device_and_back,
    );
    check(
        "lost right",
        whoever_lost_the_right_keeps_the_work_as_a_copy,
    );
    check(
        "one device twice",
        a_device_that_exists_twice_replaces_nothing,
    );
    check("cut short", a_save_goes_on_where_it_was_cut_short);
    check(
        "sandboxes",
        a_sandbox_goes_on_with_the_files_of_another_device,
    );
    check("secrets", no_secret_is_written_down);
}

struct Device {
    home: PathBuf,
    volumes: VolumeRegistry,
}

impl Drop for Device {
    fn drop(&mut self) {
        // The sandbox of a test that failed.
        if self.home.join("sandboxes").exists() {
            self.nanosb(&["stop", "a"]);
        }
        let _ = client::switch(&self.home, false);
    }
}

impl Device {
    fn at(home: PathBuf) -> Self {
        let volumes = VolumeRegistry::with_root(volumes_in(&home));
        Device { home, volumes }
    }

    fn create(&self, name: &str) {
        let spec = VolumeSpec {
            name: name.into(),
            dir: None,
            disk_image: None,
            fstype: None,
            quota_bytes: Some(DISK),
            managed: true,
        };
        self.volumes.create(&spec).unwrap();
    }

    fn volume(&self, name: &str) -> SharedVolume {
        self.volumes.shared(name).unwrap()
    }

    fn link(&self, name: &str) -> Link {
        self.volume(name).link().unwrap().unwrap()
    }

    /// What a sandbox does that writes `bytes` at `at` MiB, and stops.
    fn sandbox(&self, name: &str, at: usize, bytes: &[u8]) -> Option<String> {
        let v = self.volume(name);
        v.begin_writing().unwrap();
        let mut disk = File::options().write(true).open(v.disk()).unwrap();
        disk.seek(SeekFrom::Start((at * MIB) as u64)).unwrap();
        disk.write_all(bytes).unwrap();
        drop(disk);
        let told = v.end_writing(&self.home, &self.volumes).unwrap();
        client::wake(&self.home).unwrap();
        told
    }

    fn ask(&self, ask: Ask) -> anyhow::Result<String> {
        client::ask(&self.home, &ask, &mut |_| {})
    }

    fn link_to_cloud(&self, name: &str) {
        self.ask(Ask::Link {
            volume: name.into(),
            cloud_name: name.into(),
        })
        .unwrap();
        self.push(name, false).unwrap();
    }

    fn push(&self, name: &str, hand_over: bool) -> anyhow::Result<String> {
        wait_for_push(&self.volume(name), &|| None).unwrap();
        self.ask(Ask::Push {
            volume: name.into(),
            hand_over,
        })
    }

    fn pull(&self, what: &str, new_name: Option<&str>, take_over: bool) -> anyhow::Result<String> {
        self.ask(Ask::Pull {
            volume: what.into(),
            new_name: new_name.map(String::from),
            take_over,
        })
    }

    /// Wait until the background work is done: nothing waits to be sent.
    fn settled(&self, name: &str) -> Link {
        let until = Instant::now() + Duration::from_secs(60);
        loop {
            let link = self.link(name);
            if link.waiting.is_none() {
                return link;
            }
            assert!(Instant::now() < until, "not sent: {link:?}\n{}", self.log());
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    fn log(&self) -> String {
        fs::read_to_string(self.home.join("cloud/sync.log")).unwrap()
    }

    fn disk(&self, name: &str) -> Vec<u8> {
        fs::read(self.volume(name).disk()).unwrap()
    }

    /// Run `nanosb` as the user of this device does.
    fn nanosb(&self, args: &[&str]) -> std::process::Output {
        let bin = std::env::var_os("NANOSB_BINARY_PATH").expect("NANOSB_BINARY_PATH");
        let mut nanosb = Command::new(bin);
        nanosb.env("NANOSB_HOME", &self.home).args(args);
        nanosb.stdin(Stdio::null()).output().unwrap()
    }

    /// The same, for what must succeed.
    fn cli(&self, args: &[&str]) -> String {
        let out = self.nanosb(args);
        let said = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "{args:?}: {said}\n{}", self.log());
        String::from_utf8(out.stdout).unwrap()
    }

    fn names(&self) -> Vec<String> {
        self.volumes.list().into_iter().map(|v| v.name).collect()
    }
}

/// Bytes that do not compress, and differ with `seed`.
fn noise(mib: usize, seed: u64) -> Vec<u8> {
    let mut x = seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1;
    let next = || {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        x.to_le_bytes()
    };
    std::iter::repeat_with(next)
        .take(mib * MIB / 8)
        .flatten()
        .collect()
}

fn same(a: &[u8], b: &[u8]) {
    assert!(a == b, "the disks differ");
}

fn a_volume_goes_from_device_to_device_and_back(cloud: &Cloud) {
    let user = cloud.sign_in("mira");
    let (laptop, desktop) = (
        cloud.device(&user, "laptop"),
        cloud.device(&user, "desktop"),
    );
    laptop.create("shop");
    laptop.sandbox("shop", 8, &noise(6, 1));
    laptop.link_to_cloud("shop");
    // A stop is enough: it is sent in the background.
    laptop.sandbox("shop", 9, b"edited");
    let link = laptop.settled("shop");
    assert!(!link.is_unsaved() && link.writes, "{link:?}");
    // Only what changed was sent.
    let log = laptop.log();
    let sent = log
        .lines()
        .rev()
        .find(|l| l.contains("bytes sent"))
        .unwrap();
    let sent: usize = sent.split(' ').rev().nth(2).unwrap().parse().unwrap();
    assert!(sent > 0 && sent < 2 * MIB, "{sent} bytes for one block");

    // While the laptop writes, the desktop does not get it.
    let id = link.volume.to_string();
    let e = desktop.pull(&id, None, false).unwrap_err().to_string();
    assert!(e.contains("the device 'laptop' writes"), "{e}");
    assert!(desktop.names().is_empty());

    laptop.push("shop", true).unwrap();
    assert!(laptop.volume("shop").begin_writing().is_err());
    desktop.pull(&id, None, false).unwrap();
    same(&laptop.disk("shop"), &desktop.disk("shop"));

    // And back, into the volume that is there.
    desktop.sandbox("shop", 100, &noise(2, 2));
    desktop.push("shop", true).unwrap();
    laptop.pull("shop", None, false).unwrap();
    same(&laptop.disk("shop"), &desktop.disk("shop"));
    assert_eq!(
        laptop.names(),
        ["shop"],
        "nothing was lost, so there is no copy"
    );
    laptop.sandbox("shop", 0, b"again");
    laptop.settled("shop");

    // Two volumes are never joined, whichever way.
    desktop.create("notes");
    laptop.create("notes");
    laptop.link_to_cloud("notes");
    let taken = desktop.ask(Ask::Link {
        volume: "notes".into(),
        cloud_name: "Notes".into(),
    });
    assert!(taken.unwrap_err().to_string().contains("--as"));
    laptop.push("notes", true).unwrap();
    let id = laptop.link("notes").volume.to_string();
    let e = desktop.pull(&id, None, false).unwrap_err().to_string();
    assert!(e.contains("--as"), "{e}");
    desktop.pull(&id, Some("other notes"), false).unwrap();

    // Unlinked, both stay.
    let unlink = Ask::Unlink {
        volume: "other notes".into(),
    };
    desktop.ask(unlink).unwrap();
    assert_eq!(desktop.volume("other notes").link().unwrap(), None);
    desktop.sandbox("other notes", 0, b"mine");
    laptop.pull("notes", None, false).unwrap();
}

fn whoever_lost_the_right_keeps_the_work_as_a_copy(cloud: &Cloud) {
    let user = cloud.sign_in("noor");
    let (laptop, desktop) = (
        cloud.device(&user, "laptop"),
        cloud.device(&user, "desktop"),
    );
    laptop.create("shop");
    laptop.sandbox("shop", 8, &noise(3, 1));
    laptop.link_to_cloud("shop");
    let id = laptop.link("shop").volume.to_string();

    // The laptop is off, and changes something.
    client::switch(&laptop.home, false).unwrap();
    laptop.sandbox("shop", 20, b"only on the laptop");
    let theirs = laptop.disk("shop");
    desktop.pull(&id, None, true).unwrap();
    desktop.sandbox("shop", 30, b"on the desktop");
    desktop.settled("shop");

    // It is back.
    client::switch(&laptop.home, true).unwrap();
    let link = laptop.settled("shop");
    assert!(!link.writes);
    let names = laptop.names();
    assert_eq!(names.len(), 2, "{names:?}");
    assert!(names[1].starts_with("shop (from laptop, "), "{names:?}");
    assert!(link.notice.unwrap().contains(&names[1]));
    same(&laptop.disk(&names[1]), &theirs);
    let refused = laptop.volume("shop").begin_writing().unwrap_err();
    assert!(refused.to_string().contains(&names[1]), "{refused}");
    // The other one was not touched, and the laptop can continue it.
    desktop.push("shop", true).unwrap();
    laptop.pull("shop", None, false).unwrap();
    same(&laptop.disk("shop"), &desktop.disk("shop"));
    same(&laptop.disk(&names[1]), &theirs);
}

/// `$NANOSB_HOME` was restored from a backup, so one device exists twice (C1).
fn a_device_that_exists_twice_replaces_nothing(cloud: &Cloud) {
    let one = cloud.device(&cloud.sign_in("olga"), "laptop");
    one.create("shop");
    one.sandbox("shop", 8, &noise(3, 1));
    one.link_to_cloud("shop");
    client::switch(&one.home, false).unwrap();
    let twin = one.home.with_extension("twin");
    run(Command::new("cp").arg("-cR").arg(&one.home).arg(&twin));
    let twin = Device::at(twin);
    client::switch(&one.home, true).unwrap();
    client::switch(&twin.home, true).unwrap();

    one.sandbox("shop", 20, b"one");
    one.settled("shop");
    twin.sandbox("shop", 20, b"twin");
    let work = twin.disk("shop");
    let link = twin.settled("shop");
    assert!(!link.writes);
    let names = twin.names();
    assert_eq!(names.len(), 2, "{names:?}\n{}", twin.log());
    same(&twin.disk(&names[1]), &work);
    // The first one goes on, and the twin can have its version.
    one.sandbox("shop", 21, b"goes on");
    one.settled("shop");
    assert_eq!(one.names(), ["shop"]);
    twin.pull("shop", None, false).unwrap();
    same(&twin.disk("shop"), &one.disk("shop"));
}

fn a_save_goes_on_where_it_was_cut_short(cloud: &Cloud) {
    let user = cloud.sign_in("petr");
    let (laptop, desktop) = (
        cloud.device(&user, "laptop"),
        cloud.device(&user, "desktop"),
    );
    laptop.create("shop");
    laptop.link_to_cloud("shop");
    client::switch(&laptop.home, false).unwrap();
    laptop.sandbox("shop", 10, &noise(200, 7));
    // Sharing goes off in the middle: the process ends at once.
    client::switch(&laptop.home, true).unwrap();
    while laptop.link("shop").sending.is_none() {
        std::thread::sleep(Duration::from_millis(10));
    }
    std::thread::sleep(Duration::from_millis(400));
    client::switch(&laptop.home, false).unwrap();
    let link = laptop.link("shop");
    assert!(link.waiting.is_some() && link.sending.is_some());
    let log = laptop.log();
    std::thread::sleep(Duration::from_secs(1));
    assert_eq!(laptop.log(), log, "something still runs");

    // The next access has ended before it is used, and then blocks are missing.
    cloud.test("end-access");
    client::switch(&laptop.home, true).unwrap();
    let sent = laptop.settled("shop").sending;
    assert_eq!(sent, None);
    let log = laptop.log();
    let bytes = log.lines().last().unwrap().split(' ').rev().nth(2).unwrap();
    let after: usize = bytes.parse().unwrap();
    eprintln!("{after} of {} bytes were left after the cut", 200 * MIB);
    assert!(after > 0 && after < 200 * MIB, "{after}");

    cloud.test("lose-blocks");
    laptop.sandbox("shop", 10, &noise(3, 8));
    laptop.settled("shop");
    assert_eq!(laptop.link("shop").problem, None);
    laptop.push("shop", true).unwrap();
    cloud.test("end-access");
    let id = laptop.link("shop").volume.to_string();
    desktop.pull(&id, None, false).unwrap();
    same(&laptop.disk("shop"), &desktop.disk("shop"));
    assert!(!desktop.home.join("cloud/incoming").join(id).exists());
}

/// The whole way with the commands of the user and real microVMs.
fn a_sandbox_goes_on_with_the_files_of_another_device(cloud: &Cloud) {
    let user = cloud.sign_in("sami");
    let (one, two) = (cloud.device(&user, "one"), cloud.device(&user, "two"));
    let start = |device: &Device, name: &str| {
        device.nanosb(&[
            "run",
            "--name",
            name,
            "--exec",
            "--detach",
            "--memory",
            "512",
            "--user",
            "developer",
            "--volume",
            "shop:/home/developer",
            "alpine",
            "sleep",
            "3600",
        ])
    };
    let started = |device: &Device, name: &str| {
        let out = start(device, name);
        let said = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "{said}");
    };
    one.cli(&["volume", "create", "shop", "--size", "256m"]);
    started(&one, "a");
    let write = "cd /home/developer; echo one > a; echo upper > README; echo lower > readme";
    one.cli(&["exec", "a", "--", "sh", "-c", write]);
    // Nobody can be asked here, and nothing is linked without a yes.
    let out = one.nanosb(&["volume", "link", "shop"]);
    let said = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success() && said.contains("--yes"), "{said}");
    assert!(said.contains("secrets"), "{said}");
    assert!(one.volume("shop").link().unwrap().is_none());

    // Linked while the sandbox runs, and sent again when it stops.
    one.cli(&["volume", "link", "shop", "--yes"]);
    let first = one.settled("shop");
    assert!(first.base.is_some() && first.is_unsaved());
    one.cli(&[
        "exec",
        "a",
        "--",
        "sh",
        "-c",
        "echo more >> /home/developer/a",
    ]);
    one.cli(&["stop", "a"]);
    let link = one.settled("shop");
    assert!(link.base != first.base && !link.is_unsaved(), "{link:?}");
    let said = one.cli(&["volume", "ls"]);
    assert!(said.contains("linked, saved"), "{said}");
    assert!(!one.nanosb(&["volume", "rm", "shop"]).status.success());

    one.cli(&["volume", "push", "shop", "--hand-over"]);
    let refused = start(&one, "b");
    let said = String::from_utf8_lossy(&refused.stderr);
    assert!(!refused.status.success(), "it is in the cloud");
    assert!(said.contains("nanosb volume pull 'shop'"), "{said}");

    two.cli(&["volume", "pull", &link.volume.to_string()]);
    started(&two, "a");
    let read = "cd /home/developer; cat a README readme; stat -c %U .; echo two >> a";
    let said = two.cli(&["exec", "a", "--", "sh", "-c", read]);
    assert_eq!(said, "one\nmore\nupper\nlower\ndeveloper\n");
    two.cli(&["stop", "a"]);
    two.settled("shop");
    two.cli(&["volume", "push", "shop", "--hand-over"]);

    one.cli(&["volume", "pull", "shop"]);
    one.cli(&["restart", "a"]);
    let said = one.cli(&["exec", "a", "--", "sh", "-c", "cat /home/developer/a"]);
    assert_eq!(said, "one\nmore\ntwo\n");

    // Off ends the process, not the sandbox; its stop sends nothing.
    let said = one.cli(&["cloud", "sharing", "off"]);
    assert!(said.contains("nothing is sent"), "{said}");
    one.cli(&["stop", "a"]);
    assert!(one.link("shop").waiting.is_some());
    assert!(!nanosb_platform::sys::is_locked(&one.home.join("cloud/sync.lock")).unwrap());
    let said = one.cli(&["cloud", "status"]);
    assert!(said.contains("shop: paused"), "{said}");
}

/// No file of a device holds its credential, a key or an access, whatever went wrong.
fn no_secret_is_written_down(cloud: &Cloud) {
    let laptop = cloud.device(&cloud.sign_in("rosa"), "laptop");
    laptop.create("shop");
    laptop.sandbox("shop", 8, &noise(1, 3));
    laptop.link_to_cloud("shop");
    laptop.pull("shop", None, false).unwrap();
    laptop.pull("none", None, false).unwrap_err();
    let id = Sharing::load(&laptop.home).unwrap().device.unwrap().id;
    // Asked of the program that wrote it: nobody else may read it without a question.
    let listed = run(Command::new("security")
        .arg("dump-keychain")
        .arg(keychain(&cloud.dir)));
    assert!(listed.contains(&id.to_string()), "it is in the keychain");
    let mut files = vec![laptop.home.clone()];
    let mut read = 0;
    while let Some(path) = files.pop() {
        if path.is_dir() {
            files.extend(fs::read_dir(&path).unwrap().map(|e| e.unwrap().path()));
            continue;
        }
        // (The rest is the disk and its versions.)
        if path.extension().is_some_and(|e| e == "raw" || e == "sock") {
            continue;
        }
        let mut text = Vec::new();
        File::open(&path).unwrap().read_to_end(&mut text).unwrap();
        let text = String::from_utf8_lossy(&text);
        for secret in ["nsd_", "sig=", "volume_key", "nanosandbox_session"] {
            assert!(!text.contains(secret), "{secret} in {}", path.display());
        }
        read += 1;
    }
    assert!(read >= 5, "{read} files");
}
