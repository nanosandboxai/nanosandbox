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

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use nanosb_ext4::reader::Ext4Image;
use nanosb_ext4::{ImageBuilder, ImageOptions, Metadata};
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
    // Read from the settings, so that every call of `security` here names the test's file.
    let settings = fs::read(home.join("Library/Preferences/com.apple.security.plist")).unwrap();
    let own = b"nsbs-test.keychain-db";
    assert!(
        settings.windows(own.len()).any(|part| part == &own[..]),
        "the keychain of this test is not the default of its home"
    );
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
        let mut server = Command::new(dir.join("api"))
            .current_dir(&api)
            .env(
                "DATABASE_URL",
                format!("postgres://postgres:test@{db}/postgres?sslmode=disable"),
            )
            .env("AZURITE_ADDRESS", &storage)
            .env("STORAGE_HOST", host)
            .env("CERTIFICATES", &dir)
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

    /// Each request to the storage takes this much longer.
    fn delay(&self, ms: u32) {
        self.test(&format!("delay?ms={ms}"));
    }

    /// How many blocks were uploaded since this was asked last.
    fn uploads(&self) -> usize {
        self.test("uploads").parse().unwrap()
    }

    /// How many blocks are stored for a volume, and how many of them, opened with its key,
    /// hold `text`.
    fn search(&self, volume: uuid::Uuid, text: &str) -> (usize, usize) {
        let answer = self.test(&format!("search?volume={volume}&text={text}"));
        let found: serde_json::Value = serde_json::from_str(&answer).unwrap();
        let number = |name: &str| found[name].as_u64().unwrap() as usize;
        (number("blocks"), number("found"))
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
    check("deleted data", what_was_deleted_stays_on_the_device);
    check("secrets", no_secret_is_written_down);
    check("speed", transfers_on_a_slow_way);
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

    /// What a sandbox does that writes `bytes` to the file `at`, and stops. The files lie on
    /// the disk in the order of their names, so an earlier one stays where it is.
    fn sandbox(&self, name: &str, at: usize, bytes: &[u8]) -> Option<String> {
        self.write(name, &format!("file {at:03}"), bytes);
        self.stopped(name)
    }

    fn write(&self, name: &str, file: &str, bytes: &[u8]) {
        let v = self.volume(name);
        v.begin_writing().unwrap();
        let mut files = self.files(name);
        files.insert(file.into(), bytes.into());
        let new = self.home.join("new.raw");
        let mut image = ImageBuilder::create(&new, ImageOptions::writable(DISK)).unwrap();
        for (path, mut content) in files.iter().map(|(p, c)| (p, &c[..])) {
            let meta = Metadata::with_mode(0o644);
            image.add_file(path, &meta, &mut content).unwrap();
        }
        image.finish().unwrap();
        // libkrun cuts the file of a disk whose last blocks are free.
        let disk = File::options().write(true).open(&new).unwrap();
        disk.set_len(DISK - MIB as u64).unwrap();
        fs::rename(&new, v.disk()).unwrap();
    }

    fn stopped(&self, name: &str) -> Option<String> {
        let v = self.volume(name);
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
            secrets: Vec::new(),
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

    /// Wait until the background work is done: nothing waits to be sent, and work that
    /// cannot be sent any more is in a volume of its own.
    fn settled(&self, name: &str) -> Link {
        let until = Instant::now() + Duration::from_secs(60);
        loop {
            let link = self.link(name);
            if link.waiting.is_none() && (link.writes || !link.is_unsaved()) {
                return link;
            }
            assert!(Instant::now() < until, "not sent: {link:?}\n{}", self.log());
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    fn log(&self) -> String {
        fs::read_to_string(self.home.join("cloud/sync.log")).unwrap()
    }

    /// The files on the disk of a volume. The disk itself is not the same on two devices:
    /// what was sent is a clean copy.
    fn files(&self, name: &str) -> BTreeMap<String, Vec<u8>> {
        let mut out = BTreeMap::new();
        let mut image = Ext4Image::open(self.volume(name).disk()).unwrap();
        image
            .walk(&mut |image, path, inode| {
                if !inode.is_dir() {
                    let mut content = Vec::new();
                    image.read_content(inode, &mut content)?;
                    let path = String::from_utf8_lossy(path);
                    out.insert(path.trim_start_matches('/').to_string(), content);
                }
                Ok(())
            })
            .unwrap();
        out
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

fn same(a: &BTreeMap<String, Vec<u8>>, b: &BTreeMap<String, Vec<u8>>) {
    assert!(a == b, "{:?} is not {:?}", a.keys(), b.keys());
}

/// The blocks that were uploaded before `change`, and for it alone.
fn first_then(cloud: &Cloud, change: impl FnOnce(), device: &Device) -> (usize, usize) {
    let before = cloud.uploads();
    change();
    device.settled("shop");
    (before, cloud.uploads())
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
    // Only what changed was sent, and what cleaning touches.
    let (all, sent) = first_then(
        cloud,
        || drop(laptop.sandbox("shop", 11, b"small")),
        &laptop,
    );
    assert!(
        all >= 7 && sent < 6,
        "{sent} blocks for one small file, {all} before"
    );

    // While the laptop writes, the desktop does not get it.
    let id = link.volume.to_string();
    let e = desktop.pull(&id, None, false).unwrap_err().to_string();
    assert!(e.contains("the device 'laptop' writes"), "{e}");
    assert!(desktop.names().is_empty());

    laptop.push("shop", true).unwrap();
    assert!(laptop.volume("shop").begin_writing().is_err());
    desktop.pull(&id, None, false).unwrap();
    let disk = fs::metadata(desktop.volume("shop").disk()).unwrap();
    assert_eq!(disk.len(), DISK, "the disk has its whole size");
    same(&laptop.files("shop"), &desktop.files("shop"));

    // And back, into the volume that is there.
    desktop.sandbox("shop", 100, &noise(2, 2));
    desktop.push("shop", true).unwrap();
    laptop.pull("shop", None, false).unwrap();
    same(&laptop.files("shop"), &desktop.files("shop"));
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
        secrets: Vec::new(),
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
    let theirs = laptop.files("shop");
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
    same(&laptop.files(&names[1]), &theirs);
    let refused = laptop.volume("shop").begin_writing().unwrap_err();
    assert!(refused.to_string().contains(&names[1]), "{refused}");
    // The other one was not touched, and the laptop can continue it.
    desktop.push("shop", true).unwrap();
    laptop.pull("shop", None, false).unwrap();
    same(&laptop.files("shop"), &desktop.files("shop"));
    same(&laptop.files(&names[1]), &theirs);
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
    let work = twin.files("shop");
    let link = twin.settled("shop");
    assert!(!link.writes);
    let names = twin.names();
    assert_eq!(names.len(), 2, "{names:?}\n{}", twin.log());
    same(&twin.files(&names[1]), &work);
    // The first one goes on, and the twin can have its version.
    one.sandbox("shop", 21, b"goes on");
    one.settled("shop");
    assert_eq!(one.names(), ["shop"]);
    twin.pull("shop", None, false).unwrap();
    same(&twin.files("shop"), &one.files("shop"));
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
    cloud.delay(50);
    cloud.uploads();
    client::switch(&laptop.home, true).unwrap();
    while laptop.link("shop").sending.is_none() {
        std::thread::sleep(Duration::from_millis(10));
    }
    std::thread::sleep(Duration::from_millis(500));
    client::switch(&laptop.home, false).unwrap();
    let link = laptop.link("shop");
    assert!(link.waiting.is_some() && link.sending.is_some());
    let log = laptop.log();
    std::thread::sleep(Duration::from_secs(1));
    let before = cloud.uploads();
    std::thread::sleep(Duration::from_secs(1));
    assert_eq!(
        (laptop.log(), cloud.uploads()),
        (log, 0),
        "something still runs"
    );
    cloud.delay(0);

    // The next access has ended before it is used, and then blocks are missing.
    cloud.test("end-access");
    client::switch(&laptop.home, true).unwrap();
    assert_eq!(laptop.settled("shop").sending, None);
    let after = cloud.uploads();
    eprintln!("{before} blocks before the cut, {after} after it");
    assert!(before > 0 && after < 200, "{before} and {after}");
    assert!(before + after < 220, "{before} and {after}: sent twice");
    let copies = fs::read_dir(laptop.home.join("cloud/outgoing")).unwrap();
    assert_eq!(copies.count(), 0, "a private copy is left");

    cloud.test("lose-blocks");
    laptop.sandbox("shop", 10, &noise(3, 8));
    laptop.settled("shop");
    assert_eq!(laptop.link("shop").problem, None);
    laptop.push("shop", true).unwrap();
    cloud.test("end-access");
    let id = laptop.link("shop").volume.to_string();
    desktop.pull(&id, None, false).unwrap();
    same(&laptop.files("shop"), &desktop.files("shop"));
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
    let write = "cd /home/developer; echo one > a; echo upper > README; echo lower > readme; \
                 echo x > .env; dd if=/dev/urandom of=big bs=1M count=40 2>/dev/null; \
                 yes marker-of-a-file-that-went | head -c 3000000 > gone; sync; rm gone; sync";
    one.cli(&["exec", "a", "--", "sh", "-c", write]);
    // Nobody can be asked here, and nothing is linked without a yes.
    let out = one.nanosb(&["volume", "link", "shop"]);
    let said = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success() && said.contains("--yes"), "{said}");
    assert!(said.contains("look like secrets:\n  .env\n"), "{said}");
    assert!(one.volume("shop").link().unwrap().is_none());
    cloud.uploads();

    // Linked while the sandbox runs, and sent again when it stops.
    one.cli(&["volume", "link", "shop", "--yes"]);
    let first = one.settled("shop");
    assert!(first.base.is_some() && first.is_unsaved());
    let all = cloud.uploads();
    one.cli(&[
        "exec",
        "a",
        "--",
        "sh",
        "-c",
        "echo more >> /home/developer/a; echo x > /home/developer/.netrc",
    ]);
    one.cli(&["stop", "a"]);
    let link = one.settled("shop");
    assert!(link.base != first.base && !link.is_unsaved(), "{link:?}");
    // Of a disk that a sandbox used, only what changed is sent again.
    let sent = cloud.uploads();
    eprintln!("{all} blocks at first, {sent} after a small change");
    assert!(all >= 40 && sent <= 12, "{sent} of {all}");
    let id = link.volume;
    assert_eq!(cloud.search(id, "marker-of-a-file-that-went").1, 0);
    // A new file that looks like a secret stops nothing, and the user sees it. The one he
    // was asked about is not told again.
    let said = one.cli(&["cloud", "status"]);
    assert!(said.contains("look like secrets:\n      .netrc"), "{said}");
    assert!(!said.contains(".env"), "{said}");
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

/// What was deleted is still in the free blocks of a disk. None of it is in a block that
/// was ever uploaded, and a disk that cannot be cleaned is not sent.
fn what_was_deleted_stays_on_the_device(cloud: &Cloud) {
    let laptop = cloud.device(&cloud.sign_in("vera"), "laptop");
    laptop.create("shop");
    laptop.write("shop", "file", b"marker-that-is-there");
    let disk = laptop.volume("shop").disk();
    let mut file = File::options().write(true).open(&disk).unwrap();
    for at in [100, 200] {
        file.seek(SeekFrom::Start((at * MIB) as u64)).unwrap();
        file.write_all(&b"marker-that-went ".repeat(100_000))
            .unwrap();
    }
    laptop.stopped("shop");
    laptop.link_to_cloud("shop");
    let id = laptop.link("shop").volume;
    // The search finds what is there, and the disk here does have the other one.
    let (blocks, found) = cloud.search(id, "marker-that-is-there");
    assert!(blocks > 0 && found > 0, "{found} of {blocks}");
    assert_eq!(cloud.search(id, "marker-that-went"), (blocks, 0));
    let version = laptop.volume("shop").checkpoints().unwrap().remove(0);
    let version = fs::read(laptop.volume("shop").version_disk(&version.id)).unwrap();
    let went = b"marker-that-went";
    assert!(version[100 * MIB..101 * MIB].starts_with(went));

    // No file system: the helper cannot clean it.
    cloud.uploads();
    let v = laptop.volume("shop");
    v.begin_writing().unwrap();
    fs::write(&disk, b"no file system").unwrap();
    laptop.stopped("shop");
    let e = laptop.push("shop", false).unwrap_err().to_string();
    assert!(e.contains("not cleaned, so nothing was sent"), "{e}");
    assert_eq!(cloud.uploads(), 0);
    let link = laptop.link("shop");
    assert!(link.waiting.is_some() && link.problem.is_some());
}

/// How long 100 MiB take when each request to the storage takes 50 ms longer.
fn transfers_on_a_slow_way(cloud: &Cloud) {
    let user = cloud.sign_in("wim");
    let (laptop, desktop) = (
        cloud.device(&user, "laptop"),
        cloud.device(&user, "desktop"),
    );
    for (ms, seed) in [(0, 1), (50, 2)] {
        let name = format!("speed {ms}");
        laptop.create(&name);
        laptop.link_to_cloud(&name);
        client::switch(&laptop.home, false).unwrap();
        laptop.sandbox(&name, 1, &noise(100, seed));
        // Cleaning is the same for a disk of any size, and is not the question here.
        client::switch(&laptop.home, true).unwrap();
        while laptop.link(&name).sending.is_none() {
            std::thread::sleep(Duration::from_millis(5));
        }
        cloud.delay(ms);
        let began = Instant::now();
        laptop.settled(&name);
        let push = began.elapsed().as_secs_f32();
        cloud.delay(0);
        laptop.push(&name, true).unwrap();
        cloud.delay(ms);
        let began = Instant::now();
        let id = laptop.link(&name).volume.to_string();
        desktop.pull(&id, None, false).unwrap();
        let pull = began.elapsed().as_secs_f32();
        cloud.delay(0);
        same(&laptop.files(&name), &desktop.files(&name));
        eprintln!("100 MiB with {ms} ms more for each request: push {push:.1} s, pull {pull:.1} s");
    }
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
