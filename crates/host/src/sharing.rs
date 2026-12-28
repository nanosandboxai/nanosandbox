//! What this device records about sharing volumes with the cloud
//! (`docs/decisions/volume-sharing.md`). Nothing here opens a connection or knows a
//! credential: that is `nanosb-volume-sync`, in a process of its own.
//!
//! ```text
//! $NANOSB_HOME/cloud/sharing.json     # the switch, and which device this is
//! volumes/<name>/link.json            # the volume in the cloud that a volume is linked to
//! ```
//!
//! Without these files nothing is shared. The records are a cache: what the cloud
//! answers wins over them.

use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use nanosb_protocol::{CheckpointReason, VolumeCheckpointInfo};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::shared_volumes::{Error, Result, SharedVolume};
use crate::volumes::{VolumeError, VolumeRegistry};

/// The folder of what sharing needs, under `$NANOSB_HOME`.
pub fn cloud_dir(home: &Path) -> PathBuf {
    home.join("cloud")
}

/// This device, as it is registered in the cloud. Its credential is not here.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Device {
    /// The address of the cloud's API.
    pub api_url: String,
    pub id: Uuid,
    pub name: String,
}

/// The two switches of the device: signed in ([`Sharing::device`]), and sharing.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Sharing {
    #[serde(default)]
    pub on: bool,
    #[serde(default)]
    pub device: Option<Device>,
}

impl Sharing {
    fn file(home: &Path) -> PathBuf {
        cloud_dir(home).join("sharing.json")
    }

    /// The switches of this device. A file that cannot be read is an error, never "on".
    pub fn load(home: &Path) -> io::Result<Self> {
        match read_json(&Self::file(home))? {
            Some(sharing) => Ok(sharing),
            None => Ok(Sharing::default()),
        }
    }

    pub fn save(&self, home: &Path) -> io::Result<()> {
        let dir = cloud_dir(home);
        fs::create_dir_all(&dir)?;
        nanosb_platform::sys::restrict_to_user(&dir, true)?;
        write_json(&Self::file(home), self)
    }

    /// The device when it may share now: it is signed in, and sharing is on.
    pub fn active(&self) -> Option<&Device> {
        self.device.as_ref().filter(|_| self.on)
    }
}

/// A saved version that waits to be sent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Waiting {
    /// The id of the version ([`VolumeCheckpointInfo::id`]).
    pub version: String,
    /// [`Link::changes`] that the version holds.
    pub changes: u64,
}

/// A checkpoint that is on its way: with it a save goes on after a restart, and an
/// answer that was lost is understood.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Sending {
    pub checkpoint: Uuid,
    pub version: Waiting,
    pub previous: Option<Uuid>,
}

/// The link of a volume of this device to one in the cloud.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Link {
    /// The id of the volume in the cloud. A volume is known by it, never by its name.
    pub volume: Uuid,
    /// The device that linked it.
    pub device: Uuid,
    /// Whether this device has the right to write.
    pub writes: bool,
    /// The checkpoint that the disk was made from.
    pub base: Option<Uuid>,
    /// Goes up whenever the disk may change.
    pub changes: u64,
    /// [`Link::changes`] when it was last the same as in the cloud.
    pub saved: u64,
    /// When that was, for people.
    pub saved_at_ms: Option<u64>,
    pub waiting: Option<Waiting>,
    pub sending: Option<Sending>,
    /// Why the last save did not get through.
    pub problem: Option<String>,
    /// What the user should know, until the next time that the volume is saved or pulled.
    pub notice: Option<String>,
    /// The files that look like secrets which the user was told of when the volume was
    /// linked. They are names only.
    #[serde(default)]
    pub secrets: Vec<String>,
    /// Those that came later, for the user to see.
    #[serde(default)]
    pub new_secrets: Vec<String>,
    /// The link is over, and this only keeps the notice.
    pub ended: bool,
}

impl Link {
    /// The link of a volume that has never been saved to the cloud.
    pub fn new(volume: Uuid, device: Uuid) -> Self {
        Link {
            volume,
            device,
            writes: true,
            base: None,
            changes: 1,
            saved: 0,
            saved_at_ms: None,
            waiting: None,
            sending: None,
            problem: None,
            notice: None,
            secrets: Vec::new(),
            new_secrets: Vec::new(),
            ended: false,
        }
    }

    /// Whether the disk holds something that the cloud does not have.
    pub fn is_unsaved(&self) -> bool {
        self.changes != self.saved
    }

    /// The cloud should have `version`, which holds the first `changes`. `in_use`: a
    /// sandbox goes on writing.
    fn wait_for(&mut self, version: &str, changes: u64, in_use: bool) {
        // Of two saves at the same moment the later one has more. The ids rise with time.
        if self.waiting.as_ref().is_none_or(|w| *w.version < *version) {
            self.waiting = Some(Waiting {
                version: version.into(),
                changes,
            });
        }
        if in_use {
            self.changes = self.changes.max(changes + 1);
        }
    }

    /// The disk is as the checkpoint `base` of the cloud, as far as `changes` go.
    pub fn is_saved(&mut self, base: Option<Uuid>, changes: u64) {
        self.base = base;
        self.saved = changes;
        self.saved_at_ms = Some(chrono::Utc::now().timestamp_millis().max(0) as u64);
        self.sending = None;
        if self.waiting.as_ref().is_some_and(|w| w.changes <= changes) {
            self.waiting = None;
        }
        self.problem = None;
        self.notice = None;
    }

    /// These files look like secrets now. Returns those that nobody was told of yet.
    pub fn found_secrets(&mut self, found: Vec<String>) -> Vec<String> {
        let mut late = found;
        late.retain(|path| !self.secrets.contains(path));
        let before = std::mem::replace(&mut self.new_secrets, late.clone());
        late.retain(|path| !before.contains(path));
        late
    }

    /// The state of a volume with this link, in the words of the documentation.
    pub fn state(&self, sharing: &Sharing) -> String {
        if sharing.device.as_ref().is_some_and(|d| d.id != self.device) {
            return "linked to another account".into();
        }
        if !self.writes {
            return "in the cloud".into();
        }
        if sharing.active().is_none() {
            return "paused".into();
        }
        match (&self.problem, self.is_unsaved()) {
            (Some(_), _) => "linked, not saved".into(),
            (None, true) if self.waiting.is_some() => "linked, upload waiting".into(),
            (None, true) => "linked, saved at the next stop".into(),
            (None, false) => "linked, saved".into(),
        }
    }
}

fn read_json<T: serde::de::DeserializeOwned>(path: &Path) -> io::Result<Option<T>> {
    let text = match fs::read(path) {
        Ok(text) => text,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    serde_json::from_slice(&text)
        .map(Some)
        .map_err(io::Error::from)
}

/// Write a file whole or not at all, readable by the user only.
fn write_json(path: &Path, value: &impl Serialize) -> io::Result<()> {
    let tmp = path.with_extension("tmp");
    let mut file = File::create(&tmp)?;
    nanosb_platform::sys::restrict_to_user(&tmp, false)?;
    file.write_all(&serde_json::to_vec_pretty(value)?)?;
    file.sync_all()?;
    drop(file);
    nanosb_platform::fs::replace_file(&tmp, path)
}

/// The links of volumes. Each change holds a lock of its own for a moment, so that the
/// sandbox that stops and the process that sends do not undo each other's.
impl SharedVolume {
    fn link_file(&self) -> PathBuf {
        self.dir().join("link.json")
    }

    /// The link with what is left of one that ended.
    pub fn link_record(&self) -> Result<Option<Link>> {
        let path = self.link_file();
        read_json(&path).map_err(|e| Error::Io(path, e))
    }

    /// The link of the volume, unless it has none.
    pub fn link(&self) -> Result<Option<Link>> {
        Ok(self.link_record()?.filter(|l| !l.ended))
    }

    fn lock_link(&self) -> Result<File> {
        let path = self.dir().join("link.lock");
        nanosb_platform::sys::lock_exclusive(&path).map_err(|e| Error::Io(path, e))
    }

    /// Link the volume, or replace its link.
    pub fn set_link(&self, link: &Link) -> Result<()> {
        let _lock = self.lock_link()?;
        self.write_link(link)
    }

    fn write_link(&self, link: &Link) -> Result<()> {
        let path = self.link_file();
        write_json(&path, link).map_err(|e| Error::Io(path, e))
    }

    /// Change the link with `f`, and return what it is then. `None`: there is none.
    pub fn change_link(&self, f: impl FnOnce(&mut Link)) -> Result<Option<Link>> {
        // A volume that was never linked gets no file for the lock.
        if !self.link_file().exists() {
            return Ok(None);
        }
        let _lock = self.lock_link()?;
        let Some(mut link) = self.link()? else {
            return Ok(None);
        };
        f(&mut link);
        self.write_link(&link)?;
        Ok(Some(link))
    }

    /// End the link: the volume is one of this device again. `notice` says why, when
    /// the user did not ask for it.
    pub fn end_link(&self, notice: Option<String>) -> Result<()> {
        let _lock = self.lock_link()?;
        match (self.link()?, notice) {
            (None, _) => Ok(()),
            (Some(mut link), Some(notice)) => {
                (link.ended, link.notice) = (true, Some(notice));
                self.write_link(&link)
            }
            (Some(_), None) => {
                let path = self.link_file();
                fs::remove_file(&path).map_err(|e| Error::Io(path, e))
            }
        }
    }

    /// Fail when the volume is written somewhere else: its disk here is only a cache.
    pub fn check_writes_here(&self) -> Result<()> {
        match self.link()? {
            Some(link) if !link.writes => Err(Error::InCloud {
                volume: self.name().into(),
                notice: link.notice,
            }),
            _ => Ok(()),
        }
    }

    /// A sandbox is about to write to the volume: from now on its disk may differ from
    /// what the cloud has, also when no stop is ever seen.
    pub fn begin_writing(&self) -> Result<()> {
        let mut writes = true;
        self.change_link(|link| {
            writes = link.writes;
            link.changes += u64::from(writes);
        })?;
        match writes {
            true => Ok(()),
            false => self.check_writes_here(),
        }
    }

    /// [`SharedVolume::checkpoint`] of a volume that may be linked: the version then waits
    /// to be sent.
    pub fn checkpoint_to_send(
        &self,
        reason: CheckpointReason,
        flush: &dyn Fn() -> Option<String>,
    ) -> Result<VolumeCheckpointInfo> {
        // Counted before the disk is copied: what comes after that is not in the version.
        let link = self.change_link(|link| link.changes += 1)?;
        let in_use = link.is_some() && self.in_use()?;
        let version = self.checkpoint(reason, flush)?;
        if let Some(link) = link {
            self.change_link(|l| l.wait_for(&version.id, link.changes, in_use))?;
        }
        Ok(version)
    }

    /// The sandbox that wrote to the volume has stopped: save its content. When the
    /// device lost the right to write meanwhile, its work becomes a volume of its own:
    /// what the user should know of that.
    pub fn end_writing(
        &self,
        home: &Path,
        registry: &VolumeRegistry,
    ) -> std::result::Result<Option<String>, VolumeError> {
        self.checkpoint_to_send(CheckpointReason::Stop, &|| None)?;
        match self.link()? {
            Some(link) if !link.writes => self.keep_as_copy(home, registry),
            _ => Ok(None),
        }
    }

    /// This device may no longer write to the volume. What only it has becomes a volume
    /// of its own (V7): nothing is mixed, and nothing is lost. While a sandbox still
    /// writes this waits for its stop. What the user should know.
    pub fn keep_as_copy(
        &self,
        home: &Path,
        registry: &VolumeRegistry,
    ) -> std::result::Result<Option<String>, VolumeError> {
        // First, so that nothing starts with it any more, and nothing is sent.
        let link = self.change_link(|link| {
            link.writes = false;
            (link.waiting, link.sending, link.problem) = (None, None, None);
        })?;
        let Some(link) = link.filter(Link::is_unsaved) else {
            return Ok(None);
        };
        if self.in_use()? {
            let notice = format!(
                "'{}' was continued somewhere else. When the sandbox that uses it here stops, its work becomes a volume of its own",
                self.name()
            );
            self.change_link(|l| l.notice = Some(notice))?;
            return Ok(None);
        }
        let device = Sharing::load(home).map_err(VolumeError::Io)?.device;
        let device = device.map_or("this device".into(), |d| d.name);
        let copy = registry.copy_with_free_name(self.name(), &copy_name(self.name(), &device))?;
        let notice = format!(
            "'{}' was continued somewhere else. What this device changed since its last save is in the volume '{}'",
            self.name(),
            copy.name
        );
        self.change_link(|l| {
            l.saved = link.changes;
            l.notice = Some(notice.clone());
        })?;
        Ok(Some(notice))
    }
}

/// The volumes whose saved version waits to be sent.
pub fn waiting(registry: &VolumeRegistry) -> Vec<String> {
    let shared = registry.list().into_iter().filter(|v| v.managed);
    shared
        .filter(|v| {
            let link = registry.shared(&v.name).and_then(|v| Ok(v.link()?));
            matches!(link, Ok(Some(l)) if l.waiting.is_some())
        })
        .map(|v| v.name)
        .collect()
}

/// `shop-api (from Jan's MacBook, 26 Dec)`, without what a volume's name cannot have.
fn copy_name(volume: &str, device: &str) -> String {
    let device: String = device
        .chars()
        .map(|c| match c {
            '/' | '\\' | ':' => '-',
            c if c.is_control() => '-',
            c => c,
        })
        .collect();
    let day = chrono::Utc::now().format("%-d %b");
    format!("{volume} (from {device}, {day})")
}

#[cfg(test)]
mod tests {
    use super::*;
    use nanosb_protocol::VolumeSpec;

    struct Host {
        tmp: tempfile::TempDir,
        registry: VolumeRegistry,
    }

    impl Host {
        fn new() -> Self {
            let tmp = tempfile::tempdir().unwrap();
            let registry = VolumeRegistry::with_root(tmp.path().join("volumes"));
            Host { tmp, registry }
        }

        fn volume(&self, name: &str) -> SharedVolume {
            let spec = VolumeSpec {
                name: name.into(),
                dir: None,
                disk_image: None,
                fstype: None,
                quota_bytes: Some(64 << 20),
                managed: true,
            };
            self.registry.create(&spec).unwrap();
            self.registry.shared(name).unwrap()
        }

        fn home(&self) -> &Path {
            self.tmp.path()
        }

        fn stop(&self, v: &SharedVolume) -> Option<String> {
            v.end_writing(self.home(), &self.registry).unwrap()
        }
    }

    fn device() -> Device {
        Device {
            api_url: "https://api.example.test".into(),
            id: Uuid::from_u128(1),
            name: "Jan's Mac/Book".into(),
        }
    }

    fn linked(v: &SharedVolume) -> Link {
        v.link().unwrap().unwrap()
    }

    #[test]
    fn everything_is_off_after_an_install() {
        let h = Host::new();
        let mut s = Sharing::load(h.home()).unwrap();
        assert_eq!((s.on, s.active()), (false, None));
        assert!(!cloud_dir(h.home()).exists());
        // Each switch alone is not enough.
        s.on = true;
        assert_eq!(s.active(), None);
        s = Sharing {
            on: false,
            device: Some(device()),
        };
        assert_eq!(s.active(), None);
        s.on = true;
        s.save(h.home()).unwrap();
        assert_eq!(Sharing::load(h.home()).unwrap().active(), Some(&device()));
        fs::write(Sharing::file(h.home()), "{").unwrap();
        assert!(Sharing::load(h.home()).is_err(), "damaged is not on");
    }

    #[test]
    fn a_volume_without_a_link_gets_no_file() {
        let h = Host::new();
        let v = h.volume("a");
        v.begin_writing().unwrap();
        assert_eq!(h.stop(&v), None);
        v.check_writes_here().unwrap();
        for file in ["link.json", "link.lock"] {
            assert!(!v.dir().join(file).exists(), "{file}");
        }
    }

    #[test]
    fn a_stop_waits_to_be_sent() {
        let h = Host::new();
        let v = h.volume("a");
        v.set_link(&Link::new(Uuid::from_u128(5), device().id))
            .unwrap();
        v.begin_writing().unwrap();
        assert_eq!(linked(&v).waiting, None);
        assert_eq!(h.stop(&v), None);
        let link = linked(&v);
        let version = v.checkpoints().unwrap()[0].id.clone();
        let want = Waiting {
            version,
            changes: 3,
        };
        assert_eq!(link.waiting, Some(want));
        assert_eq!(waiting(&h.registry), ["a"]);
        // It got through, but the next sandbox runs already: that is not saved.
        v.begin_writing().unwrap();
        let link = v
            .change_link(|l| l.is_saved(Some(Uuid::from_u128(9)), 3))
            .unwrap()
            .unwrap();
        assert!(link.is_unsaved() && link.waiting.is_none());
        // A version of a sandbox that goes on is not all there is.
        let lock = v.dir().join(crate::shared_volumes::LOCK_FILE);
        let _vm = nanosb_platform::sys::try_lock_exclusive(&lock).unwrap();
        if nanosb_platform::sparse::clones(&v.disk(), &h.home().join("probe")) {
            v.checkpoint_to_send(CheckpointReason::Manual, &|| None)
                .unwrap();
            let link = linked(&v);
            assert_eq!((link.waiting.unwrap().changes, link.changes), (5, 6));
        }
        // A save that ends late does not push a later one away.
        let mut link = Link::new(Uuid::from_u128(5), device().id);
        link.wait_for("b", 4, false);
        link.wait_for("a", 3, true);
        assert_eq!(link.waiting.unwrap().version, "b");
    }

    #[test]
    fn what_a_device_without_the_right_changed_becomes_a_copy() {
        let h = Host::new();
        let sharing = Sharing {
            on: true,
            device: Some(device()),
        };
        sharing.save(h.home()).unwrap();
        let v = h.volume("shop");
        v.set_link(&Link::new(Uuid::from_u128(5), device().id))
            .unwrap();
        // Saved, and nothing changed since: only the right goes.
        v.change_link(|l| l.is_saved(None, 1)).unwrap();
        assert_eq!(v.keep_as_copy(h.home(), &h.registry).unwrap(), None);
        assert_eq!(h.registry.list().len(), 1);
        let refused = v.check_writes_here().unwrap_err().to_string();
        assert!(refused.contains("nanosb volume pull 'shop'"), "{refused}");
        assert!(v.begin_writing().is_err());
        assert!(v.check_free().is_err());

        // The right goes while a sandbox runs: its stop makes the copy.
        v.change_link(|l| l.writes = true).unwrap();
        v.begin_writing().unwrap();
        let lock = v.dir().join(crate::shared_volumes::LOCK_FILE);
        let vm = nanosb_platform::sys::try_lock_exclusive(&lock).unwrap();
        v.change_link(|l| l.wait_for("x", l.changes, true)).unwrap();
        assert_eq!(v.keep_as_copy(h.home(), &h.registry).unwrap(), None);
        assert_eq!(h.registry.list().len(), 1);
        assert_eq!(linked(&v).waiting, None, "nothing is sent any more");
        assert!(linked(&v).notice.unwrap().contains("stops"));
        drop(vm);
        let told = h.stop(&v).unwrap();
        let copy = h.registry.list().remove(1);
        assert!(copy.name.starts_with("shop (from Jan's Mac-Book, "));
        assert!(told.contains(&copy.name), "{told}");
        let copy = h.registry.shared(&copy.name).unwrap();
        assert_eq!(copy.link().unwrap(), None);
        copy.check_free().unwrap();
        assert_eq!(linked(&v).notice, Some(told));
        assert!(!linked(&v).is_unsaved());

        // Twice on one day.
        v.change_link(|l| (l.writes, l.changes) = (true, 99))
            .unwrap();
        v.keep_as_copy(h.home(), &h.registry).unwrap().unwrap();
        assert_eq!(h.registry.list().len(), 3);
    }

    #[test]
    fn a_link_that_ended_leaves_a_plain_volume() {
        let h = Host::new();
        let v = h.volume("a");
        let link = Link::new(Uuid::from_u128(5), device().id);
        v.set_link(&link).unwrap();
        assert!(v.clone().remove().is_err(), "it is linked");
        v.end_link(None).unwrap();
        assert_eq!(v.link_record().unwrap(), None);
        v.set_link(&link).unwrap();
        v.end_link(Some("gone".into())).unwrap();
        assert_eq!(v.link().unwrap(), None);
        let left = v.link_record().unwrap().unwrap();
        assert_eq!(left.notice.as_deref(), Some("gone"));
        v.check_free().unwrap();
        v.remove().unwrap();
    }

    #[test]
    fn only_new_secrets_are_told() {
        let mut link = Link::new(Uuid::from_u128(5), device().id);
        link.secrets = vec![".env".into()];
        let mut found = |paths: &[&str]| {
            let new = link.found_secrets(paths.iter().map(|p| p.to_string()).collect());
            (new, link.new_secrets.clone())
        };
        let no = Vec::<String>::new();
        assert_eq!(found(&[".env"]), (no.clone(), no.clone()));
        let one = vec![".netrc".to_string()];
        assert_eq!(found(&[".env", ".netrc"]), (one.clone(), one.clone()));
        assert_eq!(found(&[".env", ".netrc"]), (no.clone(), one));
        // Gone, it is not shown any more.
        assert_eq!(found(&[".env"]), (no.clone(), no));
    }

    #[test]
    fn states() {
        let on = Sharing {
            on: true,
            device: Some(device()),
        };
        let off = Sharing {
            on: false,
            ..on.clone()
        };
        let mut link = Link::new(Uuid::from_u128(5), device().id);
        assert_eq!(link.state(&on), "linked, saved at the next stop");
        link.wait_for("v", 1, false);
        assert_eq!(link.state(&on), "linked, upload waiting");
        assert_eq!(link.state(&off), "paused");
        link.problem = Some("no network".into());
        assert_eq!(link.state(&on), "linked, not saved");
        link.is_saved(None, 1);
        assert_eq!(link.state(&on), "linked, saved");
        link.writes = false;
        assert_eq!(link.state(&off), "in the cloud");
        link.device = Uuid::from_u128(2);
        assert_eq!(link.state(&on), "linked to another account");
    }
}
