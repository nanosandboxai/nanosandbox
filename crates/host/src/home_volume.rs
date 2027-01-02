//! The home volume of a project: the shared volume that each new sandbox of the
//! project has as the home of its user, so the files, tools and settings of the last
//! one are there again (`docs/decisions/shared-volumes.md`, "Home volumes").
//!
//! It is decided in two steps. [`plan`] only looks: which volume, and whether it is
//! free. [`Home::make`] makes the volume or the copy, once the sandbox is about to
//! start, and returns a [`Claim`] that keeps other starts of the project away until
//! the VM has locked the disk: whoever starts the sandbox holds it until it runs.

use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use runtime_config::{Mount, SandboxConfig, GUEST_HOME};
use sandbox::{HomeOwner, HomeVolume, OtherHome};

use crate::mounts::running_mounts_of;
use crate::volumes::{VolumeError, VolumeRegistry};

/// The size of a new home: that of a sandbox's own disk. It is sparse.
pub const HOME_BYTES: u64 = 16 << 30;

/// Asks the sandboxes under a folder that write to a disk to write everything to it.
/// What the user should know when one could not.
pub type Flush = fn(&Path, &Path) -> Option<String>;

/// The home a new sandbox gets.
#[derive(Debug, Clone)]
pub struct Home {
    /// The volume it writes to.
    pub volume: String,
    make: Make,
    /// What the start locks. A copy is nobody else's.
    claim: Option<PathBuf>,
    sandbox: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Make {
    Nothing,
    /// `None`: it belongs to no project.
    New {
        project: Option<String>,
    },
    CopyOf(String),
}

/// The home of the project is in use, and nobody said what to do then.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InUse {
    pub volume: String,
    /// The sandbox that writes to it, where that is known.
    pub by: Option<String>,
}

impl std::fmt::Display for InUse {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let by = match &self.by {
            Some(name) => format!("the sandbox '{name}'"),
            None => "another sandbox".into(),
        };
        write!(
            f,
            "the home volume '{}' of this project is in use by {by}, and only one can write to it",
            self.volume
        )
    }
}

impl std::error::Error for InUse {}

/// Whether a new sandbox of `config` has a home volume: it works for a project, as a
/// user whose home is not the project itself, on a root that can have one.
fn wanted(config: &SandboxConfig, choice: HomeVolume) -> bool {
    let beside = |place: &str| {
        let place = place.trim_end_matches('/');
        place != GUEST_HOME && !GUEST_HOME.starts_with(&format!("{place}/"))
    };
    choice != HomeVolume::Off
        && config
            .project
            .as_ref()
            .is_some_and(|p| beside(&p.mount_point))
        && !config.run_as_root
        && !config.ephemeral
        && config.home.as_deref().is_none_or(|h| h == GUEST_HOME)
        && config.rootfs.is_none()
        && !runtime_config::image_root_is_folder()
        && !config.mounts.iter().any(is_home)
}

fn is_home(mount: &Mount) -> bool {
    mount.container_path.trim_end_matches('/') == GUEST_HOME
}

/// Keep sign-ins out of the volumes that a new sandbox of `config` has as a home, whoever
/// attached them, and the conversations of the agents in ([`sandbox::deploy::kept_out`]).
/// A disk that is required is such a volume, too: that is how a sandbox in the cloud gets
/// one. A volume at any other place is the user's own.
pub fn part_homes(config: &mut SandboxConfig) {
    let home = config.home.clone().unwrap_or(GUEST_HOME.into());
    let at_home = |place: &str| {
        let place = place.trim_end_matches('/');
        // (Root's own is there with any user.)
        place == home.trim_end_matches('/') || place == "/root"
    };
    // One that is only read gets no sign-in.
    let homes = config.mounts.iter_mut();
    for mount in homes.filter(|m| m.must_work() && !m.readonly && at_home(&m.container_path)) {
        mount.keep_out = sandbox::deploy::kept_out();
        mount.on_top = sandbox::deploy::all_conversations();
    }
}

/// The home volume among the mounts of a sandbox that exists, from its `config.json`.
pub fn recorded(sandbox_dir: &Path) -> Option<Mount> {
    let text = std::fs::read(sandbox_dir.join("config.json")).ok()?;
    let config: serde_json::Value = serde_json::from_slice(&text).ok()?;
    let mounts: Vec<Mount> = serde_json::from_value(config["mounts"].clone()).ok()?;
    mounts
        .into_iter()
        .find(|m| is_home(m) && m.volume.is_some())
}

/// Give the sandbox in `sandbox_dir`, a fork that never ran, a home volume of its own: a
/// copy of its source's as that is now. Only one of the two could run otherwise. Returns
/// the name of the copy; `None`: it has no home volume that it writes to.
pub fn fork(
    sandbox_dir: &Path,
    volumes: &VolumeRegistry,
    flush: &dyn Fn(&Path) -> Option<String>,
) -> Result<Option<String>, VolumeError> {
    let Some(had) = recorded(sandbox_dir).filter(|m| !m.readonly) else {
        return Ok(None);
    };
    let had = had.volume.unwrap_or_default();
    let disk = volumes.shared(&had)?.disk();
    let copy = (1..)
        .map(|n| format!("{had} (copy {n})"))
        .find_map(
            |name| match volumes.copy_or_saved(&had, &name, &|| flush(&disk)) {
                Err(VolumeError::AlreadyExists(_) | VolumeError::Incomplete(_)) => None,
                made => Some(made),
            },
        )
        .expect("there are more names than volumes")?;
    let own = volumes.shared(&copy.name)?.disk();
    if let Err(e) = record(sandbox_dir, &had, Some((&copy.name, &own))) {
        let _ = volumes.remove(&copy.name);
        return Err(VolumeError::Io(e));
    }
    Ok(Some(copy.name))
}

/// Write into the records of the sandbox in `sandbox_dir`, which does not run, that it
/// has `other` as its home instead of the volume `had`, or none.
pub fn record(sandbox_dir: &Path, had: &str, other: Option<(&str, &Path)>) -> std::io::Result<()> {
    let change = |config: &mut serde_json::Value| -> std::io::Result<()> {
        let is_home = |m: &serde_json::Value| {
            let at = m["container_path"].as_str().unwrap_or_default();
            m["volume"].as_str() == Some(had) && at.trim_end_matches('/') == GUEST_HOME
        };
        let Some(mounts) = config["mounts"].as_array_mut() else {
            return Ok(());
        };
        match other {
            None => mounts.retain(|m| !is_home(m)),
            Some((volume, disk)) => {
                for mount in mounts.iter_mut().filter(|m| is_home(m)) {
                    mount["volume"] = volume.into();
                    mount["host_path"] = serde_json::to_value(disk)?;
                }
            }
        }
        Ok(())
    };
    for file in ["deploy.json", "config.json"] {
        let path = sandbox_dir.join(file);
        let text = match std::fs::read(&path) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e),
        };
        let mut record: serde_json::Value = serde_json::from_slice(&text)?;
        if file == "config.json" {
            change(&mut record)?;
        } else if let Some(text) = record["config_json"].as_str() {
            let mut config: serde_json::Value = serde_json::from_str(text)?;
            change(&mut config)?;
            record["config_json"] = config.to_string().into();
        }
        crate::forks::write_whole(&path, record.to_string().as_bytes())?;
    }
    Ok(())
}

/// The file that a start of the project `folder` locks, with the sandbox's name in
/// the one beside it.
fn claim_file(volumes: &VolumeRegistry, folder: &str) -> PathBuf {
    use sha2::Digest;
    let digest = sha2::Sha256::digest(folder.as_bytes());
    let name: String = digest.iter().take(16).map(|b| format!("{b:02x}")).collect();
    volumes.root().join(".homes").join(name)
}

/// The lock of the claim `file`, `None` while another start has it. One that was just
/// given up is waited for: a program that is being started has a copy of every open file
/// of its parent for a moment, and with it the lock.
fn lock(file: &Path) -> std::io::Result<Option<File>> {
    let deadline = Instant::now() + Duration::from_millis(500);
    loop {
        let lock = nanosb_platform::sys::try_lock_exclusive(file)?;
        if lock.is_some() || Instant::now() >= deadline {
            return Ok(lock);
        }
        std::thread::sleep(Duration::from_millis(25));
    }
}

/// Whose start has the claim `file`: `Some(None)` when that is not known.
fn claimed(file: &Path) -> std::io::Result<Option<Option<String>>> {
    if !file.exists() || lock(file)?.is_some() {
        return Ok(None);
    }
    let by = std::fs::read_to_string(file.with_extension("by")).ok();
    Ok(Some(by.filter(|name| !name.is_empty())))
}

/// Keeps other starts of a project away from its home, until it is dropped.
#[derive(Debug)]
pub struct Claim {
    _lock: Option<File>,
    /// What was made for this start alone: the folder of the volumes, and its name.
    made: Option<(PathBuf, String)>,
}

impl Claim {
    /// The sandbox did not start: a copy or another volume that was made for it goes. The
    /// project's own home stays, for the next one.
    pub fn give_up(self) {
        let Some((root, name)) = &self.made else {
            return;
        };
        if let Err(e) = VolumeRegistry::with_root(root.clone()).remove(name) {
            eprintln!("nanosb: the unused home volume '{name}' stays: {e}");
        }
    }
}

/// Which home a new sandbox of `config` gets, `None` when it has none. Nothing is
/// made yet. `owner` is whose home it is (`None`: the project's folder), and `sandboxes`
/// the folder of the sandboxes that may use the volumes. The error is [`InUse`] when the
/// user has to be asked.
pub fn plan(
    config: &SandboxConfig,
    choice: HomeVolume,
    owner: Option<&HomeOwner>,
    volumes: &VolumeRegistry,
    sandboxes: &Path,
) -> anyhow::Result<Option<Home>> {
    let project = match &config.project {
        Some(project) if wanted(config, choice) => project,
        _ => return Ok(None),
    };
    let named = |o: &HomeOwner| (PathBuf::from(&o.id), PathBuf::from(&o.name));
    let (id, name) = owner.map_or_else(|| (project.path.clone(), project.path.clone()), named);
    // (An id that is no folder stays as it is.)
    let folder = id.is_absolute().then(|| id.canonicalize().ok()).flatten();
    let folder = folder.as_deref().unwrap_or(&id).to_string_lossy();
    let all = volumes.list();
    let taken = |name: &str| {
        // One folder on a file system that knows no capital letters.
        let same = |v: &str| v.to_lowercase() == name.to_lowercase();
        all.iter().any(|v| same(&v.name)) || volumes.root().join(name).exists()
    };
    let free = |names: &mut dyn Iterator<Item = String>| -> String {
        let mut names = names;
        let name = Iterator::find(&mut names, |n| !taken(n));
        name.expect("there are more names than volumes")
    };
    let other = owner.and_then(|o| o.other.as_ref());
    let home = match other {
        None => all.iter().find(|v| v.home_of.as_deref() == Some(&*folder)),
        Some(OtherHome::New) => None,
        Some(OtherHome::Volume(name)) => {
            let there = all.iter().find(|v| v.managed && v.name == *name);
            Some(there.ok_or_else(|| VolumeError::NotFound(name.clone()))?)
        }
    };
    let (name, make) = match home {
        Some(home) => (home.name.clone(), Make::Nothing),
        None => {
            let place = runtime_config::project_mount_point(&name);
            let base = place.rsplit('/').next().unwrap_or("project").to_string();
            let more = (2..).map(|n| format!("{base}-{n}"));
            let project = other.is_none().then(|| folder.to_string());
            let name = free(&mut std::iter::once(base.clone()).chain(more));
            (name, Make::New { project })
        }
    };
    // One that somebody chose is claimed as its own project does, if it has one.
    let claim = claim_file(
        volumes,
        &match (other, home.and_then(|v| v.home_of.clone())) {
            (None, _) => folder.to_string(),
            (Some(_), Some(project)) => project,
            (Some(_), None) => format!("volume {}", name.to_lowercase()),
        },
    );
    let writer = match home.and_then(|_| writer(volumes, sandboxes, &name)) {
        None => claimed(&claim)?,
        writes => writes,
    };
    let Some(writer) = writer else {
        return Ok(Some(Home {
            volume: name,
            make,
            claim: Some(claim),
            sandbox: config.name.clone(),
        }));
    };
    if choice != HomeVolume::Copy {
        let (volume, by) = (name, writer);
        return Err(InUse { volume, by }.into());
    }
    Ok(Some(Home {
        volume: free(&mut (1..).map(|n| format!("{name} (copy {n})"))),
        make: Make::CopyOf(name),
        claim: None,
        sandbox: config.name.clone(),
    }))
}

/// Who writes to the volume, `Some(None)` when that is not known. A sandbox that
/// starts counts before its VM has the lock.
fn writer(volumes: &VolumeRegistry, sandboxes: &Path, name: &str) -> Option<Option<String>> {
    let volume = volumes.shared(name).ok()?;
    let mut users = running_mounts_of(sandboxes, &volume.disk()).into_iter();
    match users.next() {
        Some(user) => Some(Some(user.sandbox)),
        // One that cannot be asked is said by the start itself.
        None => volume.in_use().ok()?.then_some(None),
    }
}

/// Give the sandbox in `sandbox_dir`, which is about to be made or made again from
/// `config`, its home: the one it had, or for a new sandbox the one that [`plan`] finds.
/// Call [`Home::make`] before it starts.
pub fn attach(
    config: &mut sandbox::AgentSandboxConfig,
    sandbox_dir: &Path,
    volumes: &VolumeRegistry,
) -> anyhow::Result<Option<Home>> {
    let made = |file: &str| sandbox_dir.join(file).exists();
    if made("config.json") || made(nanosb_protocol::STATE_FILE) {
        let had = recorded(sandbox_dir).filter(|_| !config.sandbox.mounts.iter().any(is_home));
        config.sandbox.mounts.extend(had);
        return Ok(None);
    }
    // The home of another user than the agent's is not there.
    if !crate::agent::has_agent(config) && config.sandbox.user.is_none() {
        return Ok(None);
    }
    let sandboxes = sandbox_dir.parent().unwrap_or(sandbox_dir);
    let (choice, owner) = (config.home_volume, config.home_owner.as_ref());
    let home = plan(&config.sandbox, choice, owner, volumes, sandboxes)?;
    let mount = home.as_ref().map(|h| h.mount(volumes));
    config.sandbox.mounts.extend(mount);
    // Only here: a sandbox from before has its conversations in its own folder, where
    // these would hide them.
    part_homes(&mut config.sandbox);
    Ok(home)
}

/// [`Home::make`] for the sandbox in `sandbox_dir`, with the volumes of this host.
/// Without a `flush` a copy of a home in use can miss its last seconds.
pub fn make(home: &Home, sandbox_dir: &Path, flush: Option<Flush>) -> anyhow::Result<Claim> {
    let sandboxes = sandbox_dir.parent().unwrap_or(sandbox_dir);
    let flushed = |disk: &Path| flush.and_then(|flush| flush(sandboxes, disk));
    home.make(&VolumeRegistry::new(), &flushed)
}

impl Home {
    /// The mount that gives the sandbox its home.
    pub fn mount(&self, volumes: &VolumeRegistry) -> Mount {
        let disk = volumes
            .root()
            .join(&self.volume)
            .join(crate::shared_volumes::DISK_FILE);
        crate::spec::shared_disk_mount(&self.volume, disk, GUEST_HOME, false, &[])
    }

    /// What the user is told: nothing for the project's own home.
    pub fn notice(&self) -> Option<String> {
        match &self.make {
            Make::CopyOf(name) => Some(format!(
                "its home is '{}', a copy of '{name}' that is in use: what it changes there stays in the copy",
                self.volume
            )),
            Make::Nothing | Make::New { .. } => None,
        }
    }

    /// Claim the home and make its volume, unless that exists. [`InUse`] when another
    /// start was faster. `flush` as for [`Flush`].
    pub fn make(
        &self,
        volumes: &VolumeRegistry,
        flush: &dyn Fn(&Path) -> Option<String>,
    ) -> anyhow::Result<Claim> {
        let mut claim = self.claim(volumes)?;
        self.make_volume(volumes, flush, &mut claim)
            .map_err(|e| anyhow::anyhow!("the home volume '{}': {e}", self.volume))?;
        Ok(claim)
    }

    /// Claim the home for the start of the sandbox: quick, where making it can take a
    /// moment.
    pub fn claim(&self, volumes: &VolumeRegistry) -> anyhow::Result<Claim> {
        let Some(file) = &self.claim else {
            return Ok(Claim {
                _lock: None,
                made: None,
            });
        };
        std::fs::create_dir_all(volumes.root().join(".homes"))?;
        let Some(lock) = lock(file)? else {
            let (volume, by) = (self.volume.clone(), claimed(file)?.flatten());
            return Err(InUse { volume, by }.into());
        };
        File::create(file.with_extension("by"))?.write_all(self.sandbox.as_bytes())?;
        Ok(Claim {
            _lock: Some(lock),
            made: None,
        })
    }

    /// Make the volume, unless it exists, under the `claim` of [`Home::claim`].
    pub fn make_volume(
        &self,
        volumes: &VolumeRegistry,
        flush: &dyn Fn(&Path) -> Option<String>,
        claim: &mut Claim,
    ) -> Result<(), VolumeError> {
        match &self.make {
            Make::Nothing => Ok(()),
            // A restart goes on in the one it made.
            _ if volumes.shared(&self.volume).is_ok() => Ok(()),
            Make::New { project } => {
                volumes.create_home(&self.volume, project.as_deref(), HOME_BYTES)?;
                if project.is_none() {
                    claim.made = Some((volumes.root().into(), self.volume.clone()));
                }
                Ok(())
            }
            Make::CopyOf(name) => {
                let disk = volumes.shared(name)?.disk();
                volumes.copy_or_saved(name, &self.volume, &|| flush(&disk))?;
                claim.made = Some((volumes.root().into(), self.volume.clone()));
                Ok(())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use runtime_config::ProjectConfig;

    struct Host {
        _tmp: tempfile::TempDir,
        volumes: VolumeRegistry,
        sandboxes: std::path::PathBuf,
        project: std::path::PathBuf,
    }

    fn host() -> Host {
        let tmp = tempfile::tempdir().unwrap();
        let project = tmp.path().join("code/My App");
        std::fs::create_dir_all(&project).unwrap();
        Host {
            volumes: VolumeRegistry::with_root(tmp.path().join("volumes")),
            sandboxes: tmp.path().join("sandboxes"),
            project,
            _tmp: tmp,
        }
    }

    fn config(project: &Path) -> SandboxConfig {
        let mut c = SandboxConfig {
            project: Some(ProjectConfig {
                path: project.into(),
                branch: None,
                mount_point: String::new(),
                auto_sync: false,
            }),
            ..SandboxConfig::default()
        };
        c.place_project();
        c
    }

    impl Host {
        fn plan(&self, c: &SandboxConfig, choice: HomeVolume) -> anyhow::Result<Option<Home>> {
            plan(c, choice, None, &self.volumes, &self.sandboxes)
        }

        fn made(&self, c: &SandboxConfig, choice: HomeVolume) -> Home {
            let home = self.plan(c, choice).unwrap().unwrap();
            home.make(&self.volumes, &|_| None).unwrap();
            home
        }
    }

    #[test]
    fn a_fork_gets_a_copy_of_the_home() {
        let h = host();
        let c = config(&h.project);
        let home = h.made(&c, HomeVolume::Auto);
        let mut made = c.clone();
        made.mounts = vec![
            home.mount(&h.volumes),
            crate::spec::shared_disk_mount("data", "/v/data".into(), "/data", false, &[]),
        ];
        let config_json = serde_json::to_string(&made).unwrap();
        let dir = h.sandboxes.join("web-fork");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("config.json"), &config_json).unwrap();
        let deploy = serde_json::json!({ "config_json": config_json, "other": 1 });
        std::fs::write(dir.join("deploy.json"), deploy.to_string()).unwrap();

        let copy = fork(&dir, &h.volumes, &|_| None).unwrap();
        assert_eq!(copy.as_deref(), Some("My-App (copy 1)"));
        let read = |file: &str| -> serde_json::Value {
            serde_json::from_slice(&std::fs::read(dir.join(file)).unwrap()).unwrap()
        };
        let deploy = read("deploy.json");
        assert_eq!(deploy["other"], 1);
        let inner = serde_json::from_str(deploy["config_json"].as_str().unwrap()).unwrap();
        for config in [read("config.json"), inner] {
            let own = h.volumes.get("My-App (copy 1)").unwrap();
            assert_eq!(config["mounts"][0]["volume"], "My-App (copy 1)");
            assert_eq!(
                config["mounts"][0]["host_path"].as_str(),
                own.disk_image.as_deref()
            );
            assert_eq!(config["mounts"][1]["volume"], "data", "that one is shared");
        }
        assert!(h.volumes.get("My-App (copy 1)").unwrap().home_of.is_none());

        // Without a home volume there is nothing to do, and without its source an error.
        record(&dir, "My-App (copy 1)", None).unwrap();
        assert_eq!(fork(&dir, &h.volumes, &|_| None).unwrap(), None);
        std::fs::write(dir.join("config.json"), &config_json).unwrap();
        h.volumes.remove("My-App").unwrap();
        assert!(fork(&dir, &h.volumes, &|_| None).is_err());
    }

    #[test]
    fn a_home_can_belong_to_something_else_than_the_folder() {
        let h = host();
        let owner = HomeOwner {
            id: "p-1".into(),
            name: "Web shop".into(),
            other: None,
        };
        let plan = |folder: &str| {
            let c = config(&h.project.with_file_name(folder));
            let of = Some(&owner);
            plan(&c, HomeVolume::Auto, of, &h.volumes, &h.sandboxes)
                .unwrap()
                .unwrap()
        };
        let first = plan("one");
        assert_eq!(first.volume, "Web-shop");
        first.make(&h.volumes, &|_| None).unwrap();
        let made = h.volumes.get("Web-shop").unwrap();
        assert_eq!(made.home_of.as_deref(), Some("p-1"));
        assert_eq!(plan("two").volume, "Web-shop", "another folder, one home");
        let alone = h.plan(&config(&h.project), HomeVolume::Auto).unwrap();
        assert_eq!(alone.unwrap().volume, "My-App");
    }

    #[test]
    fn a_sandbox_can_have_another_volume_than_the_projects() {
        let h = host();
        let c = config(&h.project);
        h.made(&c, HomeVolume::Auto);
        h.volumes
            .create_home("tools", Some("/code/api"), 64 << 20)
            .unwrap();
        let with = |choice, other| {
            let owner = HomeOwner {
                id: h.project.to_string_lossy().into(),
                name: "My App".into(),
                other: Some(other),
            };
            plan(&c, choice, Some(&owner), &h.volumes, &h.sandboxes)
        };
        let tools = || OtherHome::Volume("tools".into());

        let home = with(HomeVolume::Auto, tools()).unwrap().unwrap();
        assert_eq!(
            (home.volume.as_str(), &home.make),
            ("tools", &Make::Nothing)
        );
        // Its own project and this one do not get it at the same moment.
        let claim = home.make(&h.volumes, &|_| None).unwrap();
        let api = HomeOwner {
            id: "/code/api".into(),
            name: "api".into(),
            other: None,
        };
        let own = plan(&c, HomeVolume::Auto, Some(&api), &h.volumes, &h.sandboxes);
        assert_eq!(
            own.unwrap_err().downcast::<InUse>().unwrap().volume,
            "tools"
        );
        let copy = with(HomeVolume::Copy, tools()).unwrap().unwrap();
        assert_eq!(copy.volume, "tools (copy 1)");
        claim.give_up();
        assert!(h.volumes.get("tools").is_ok(), "it was there before");

        // A new one is nobody's: the project goes on with its own.
        let new = with(HomeVolume::Copy, OtherHome::New).unwrap().unwrap();
        assert_eq!(new.volume, "My-App-2");
        new.make(&h.volumes, &|_| None).unwrap().give_up();
        assert!(
            h.volumes.get("My-App-2").is_err(),
            "nothing started with it"
        );
        drop(new.make(&h.volumes, &|_| None).unwrap());
        assert_eq!(h.volumes.get("My-App-2").unwrap().home_of, None);
        let next = h.plan(&c, HomeVolume::Auto).unwrap().unwrap();
        assert_eq!(next.volume, "My-App");

        let gone = with(HomeVolume::Auto, OtherHome::Volume("old".into()));
        assert!(gone.unwrap_err().to_string().contains("old"));
    }

    #[test]
    fn each_new_sandbox_of_a_project_gets_its_home() {
        let h = host();
        let c = config(&h.project);
        let first = h.plan(&c, HomeVolume::Auto).unwrap().unwrap();
        assert_eq!(first.volume, "My-App");
        assert!(!h.volumes.root().exists(), "planning makes nothing");
        drop(first.make(&h.volumes, &|_| None).unwrap());
        let made = h.volumes.get("My-App").unwrap();
        assert_eq!((made.managed, made.quota_bytes), (true, Some(HOME_BYTES)));
        let mount = first.mount(&h.volumes);
        assert_eq!(mount.host_path, Path::new(&made.disk_image.unwrap()));
        assert_eq!(mount.container_path, GUEST_HOME);
        assert_eq!(mount.volume.as_deref(), Some("My-App"));

        // The next one has the same, by another path to the folder too.
        let again = h.made(&config(&h.project.join("../My App")), HomeVolume::Auto);
        assert_eq!((again.volume.as_str(), again.notice()), ("My-App", None));
        assert_eq!(h.volumes.list().len(), 1);

        // Another project of the same name has its own.
        let other = h.project.parent().unwrap().join("old/my app");
        std::fs::create_dir_all(&other).unwrap();
        assert_eq!(h.made(&config(&other), HomeVolume::Auto).volume, "my-app-2");
    }

    #[test]
    fn a_home_in_use_is_asked_about_or_copied() {
        let h = host();
        let c = config(&h.project);
        h.made(&c, HomeVolume::Auto);
        let lock = h
            .volumes
            .root()
            .join("My-App")
            .join(crate::shared_volumes::LOCK_FILE);
        let writes = nanosb_platform::sys::try_lock_exclusive(&lock).unwrap();
        assert!(writes.is_some());
        let e = h.plan(&c, HomeVolume::Auto).unwrap_err();
        let e = e.downcast::<InUse>().unwrap();
        assert_eq!((e.volume.as_str(), &e.by), ("My-App", &None));
        assert!(h.plan(&c, HomeVolume::Off).unwrap().is_none());

        let copy = h.plan(&c, HomeVolume::Copy).unwrap().unwrap();
        assert_eq!(copy.volume, "My-App (copy 1)");
        assert!(copy.notice().unwrap().contains("a copy of 'My-App'"));
        match copy.make(&h.volumes, &|_| None) {
            // Where the disk can be cloned while it is written to.
            Ok(_) => {
                let made = h.volumes.get("My-App (copy 1)").unwrap();
                assert_eq!(made.home_of, None, "the project's home stays the first");
                // One whose sandbox did not start does not stay.
                let second = h.plan(&c, HomeVolume::Copy).unwrap().unwrap();
                second.make(&h.volumes, &|_| None).unwrap().give_up();
                assert!(h.volumes.get("My-App (copy 2)").is_err());
                assert_eq!(h.made(&c, HomeVolume::Copy).volume, "My-App (copy 2)");
            }
            // Elsewhere there must be a saved version.
            Err(e) => assert!(e.to_string().contains("no saved version"), "{e}"),
        }
        drop(writes);
        assert_eq!(h.made(&c, HomeVolume::Copy).volume, "My-App");
    }

    /// Neither start has a VM yet, and the volume may not even be there.
    #[test]
    fn two_starts_at_once_do_not_get_the_same_home() {
        let h = host();
        let mut c = config(&h.project);
        c.name = "one".into();
        let one = h.plan(&c, HomeVolume::Auto).unwrap().unwrap();
        c.name = "two".into();
        let late = h.plan(&c, HomeVolume::Auto).unwrap().unwrap();
        let one = one.make(&h.volumes, &|_| None).unwrap();
        let used = |e: anyhow::Error| {
            let e = e.downcast::<InUse>().unwrap();
            assert_eq!(
                (e.volume.as_str(), e.by.as_deref()),
                ("My-App", Some("one"))
            );
        };
        used(late.make(&h.volumes, &|_| None).unwrap_err());
        used(h.plan(&c, HomeVolume::Auto).unwrap_err());
        assert_eq!(h.made(&c, HomeVolume::Copy).volume, "My-App (copy 1)");
        // The first one is given up before it ran: the home stays.
        one.give_up();
        assert!(h.volumes.get("My-App").is_ok());
        assert_eq!(h.made(&c, HomeVolume::Auto).volume, "My-App");
    }

    /// A sandbox that is made again keeps the home it had, and one from before homes
    /// existed stays without.
    #[test]
    fn a_sandbox_keeps_what_it_has() {
        let h = host();
        let dir = h.sandboxes.join("one");
        let new = || {
            let mut c = sandbox::AgentSandboxConfig {
                sandbox: config(&h.project),
                agent_type: Some(sandbox::AgentType::Claude),
                ..Default::default()
            };
            c.sandbox.name = "one".into();
            c
        };
        let mut c = new();
        let home = attach(&mut c, &dir, &h.volumes).unwrap().unwrap();
        let _held = home.make(&h.volumes, &|_| None).unwrap();
        std::fs::create_dir_all(&dir).unwrap();
        let record = |c: &sandbox::AgentSandboxConfig| {
            let text = serde_json::to_string(&c.sandbox).unwrap();
            std::fs::write(dir.join("config.json"), text).unwrap();
        };
        record(&c);
        let mut again = new();
        // One that runs no agent has another home.
        let mut plain = new();
        plain.agent_type = None;
        let elsewhere = h.sandboxes.join("plain");
        assert!(attach(&mut plain, &elsewhere, &h.volumes)
            .unwrap()
            .is_none());
        // The claim of the first start is still held.
        assert!(attach(&mut again, &dir, &h.volumes).unwrap().is_none());
        assert_eq!(again.sandbox.mounts.len(), 1);
        assert!(again.sandbox.mounts[0]
            .on_top
            .contains(&".claude/projects".into()));
        assert_eq!(
            again.sandbox.mounts[0].host_path,
            c.sandbox.mounts[0].host_path
        );
        // One whose conversations are in its own folder keeps them there.
        let mut before = c.clone();
        before.sandbox.mounts[0].on_top.clear();
        record(&before);
        let mut again = new();
        assert!(attach(&mut again, &dir, &h.volumes).unwrap().is_none());
        assert!(again.sandbox.mounts[0].on_top.is_empty());
        assert!(!crate::conversations::in_home(
            &dir,
            sandbox::AgentType::Claude
        ));
        record(&new());
        let mut old = new();
        assert!(attach(&mut old, &dir, &h.volumes).unwrap().is_none());
        assert!(old.sandbox.mounts.is_empty());
    }

    /// Of every agent and tool, whichever agent the sandbox runs, and only at the home.
    #[test]
    fn no_home_gets_sign_ins() {
        let h = host();
        for agent in [None, Some(sandbox::AgentType::Opencode)] {
            let mut c = sandbox::AgentSandboxConfig {
                sandbox: config(&h.project),
                agent_type: agent,
                ..Default::default()
            };
            c.sandbox.user = Some("developer".into());
            attach(&mut c, &h.sandboxes.join("new"), &h.volumes).unwrap();
            let home = &c.sandbox.mounts[0];
            assert_eq!(home.keep_out, sandbox::deploy::kept_out());
            assert_eq!(home.on_top, sandbox::deploy::all_conversations());
        }
        let parted = |place: &str, change: &dyn Fn(&mut Mount, &mut SandboxConfig)| {
            let mut c = SandboxConfig::default();
            let mut mount = crate::spec::shared_disk_mount("v", "/v".into(), place, false, &[]);
            change(&mut mount, &mut c);
            c.mounts = vec![mount];
            part_homes(&mut c);
            assert_eq!(
                c.mounts[0].keep_out.is_empty(),
                c.mounts[0].on_top.is_empty()
            );
            !c.mounts[0].keep_out.is_empty()
        };
        assert!(parted("/home/developer/", &|_, _| {}));
        assert!(parted("/root", &|_, _| {}));
        assert!(!parted("/data", &|_, _| {}));
        assert!(parted("/srv/me", &|_, c| c.home = Some("/srv/me".into())));
        assert!(!parted(GUEST_HOME, &|m, _| m.readonly = true));
        // A disk by its path: only one that is required is prepared by the guest.
        let by_path = |m: &mut Mount| m.volume = None;
        assert!(!parted(GUEST_HOME, &|m, _| by_path(m)));
        assert!(parted(GUEST_HOME, &|m, _| {
            by_path(m);
            m.required = true;
        }));
    }

    #[test]
    fn a_sandbox_without_a_place_for_it_has_none() {
        let h = host();
        let none = |change: &dyn Fn(&mut SandboxConfig)| {
            let mut c = config(&h.project);
            change(&mut c);
            assert!(h.plan(&c, HomeVolume::Auto).unwrap().is_none(), "{c:?}");
        };
        none(&|c| c.project = None);
        none(&|c| c.project.as_mut().unwrap().mount_point = GUEST_HOME.into());
        none(&|c| c.project.as_mut().unwrap().mount_point = "/home".into());
        none(&|c| c.run_as_root = true);
        none(&|c| c.ephemeral = true);
        none(&|c| c.home = Some("/srv/me".into()));
        none(&|c| c.mounts = vec![Mount::bind("/data", "/home/developer/")]);
    }
}
