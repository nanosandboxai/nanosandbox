//! Link, push and pull.
//!
//! What the cloud answers decides, never this device's record or its clock. Whoever
//! has lost the right to write keeps the work as a volume of its own, and nothing is
//! ever mixed (decisions V7 and V11 of nanosandboxai/cloud#117).

use std::fs;
use std::path::{Path, PathBuf};

use nanosb_host::shared_volumes::SharedVolume;
use nanosb_host::sharing::{cloud_dir, Link, Sending};
use nanosb_host::volumes::{volumes_in, VolumeRegistry};
use nanosb_protocol::{CheckpointReason, VolumeCheckpointInfo};
use nanosb_volume::{Arch, Checkpoint, DirStore, Metadata, Reason, Scope, BLOCK_BYTES};
use uuid::Uuid;

use crate::blobs::{Blobs, Kept};
use crate::clean::clean;
use crate::cloud::{Cloud, CloudVolume, Roots, Save};
use crate::credential::Credentials;
use crate::error::{Error, Result};

const GIB: u64 = 1 << 30;

/// The user of the home in the agents' images. The host does not look into a disk, so
/// a volume whose files belong to somebody else cannot be told.
const DEVELOPER: u32 = 1000;

/// How often blocks that the API does not find are uploaded again.
const UPLOADS: usize = 3;

/// How far a transfer is, in bytes as they are stored.
pub type Progress<'a> = &'a dyn Fn(u64);

/// Sharing on this device: its volumes, and what it takes to reach the cloud.
pub struct Sync {
    pub home: PathBuf,
    pub registry: VolumeRegistry,
    pub credentials: Box<dyn Credentials>,
    pub roots: Roots,
}

/// What came of a push.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Pushed {
    /// The cloud has it, after this many bytes. `new_secrets`: files that look like
    /// secrets, and that nobody was told of before.
    Saved {
        bytes: u64,
        new_secrets: Vec<String>,
    },
    /// There was nothing to send.
    UpToDate,
    /// The right to write was lost, or the volume is gone: what the user should know.
    Ended(String),
}

/// The type of processor that programs on this device are made for.
fn arch() -> Arch {
    match cfg!(target_arch = "aarch64") {
        true => Arch::Aarch64,
        false => Arch::X86_64,
    }
}

impl Sync {
    pub fn new(home: &Path, credentials: Box<dyn Credentials>, roots: Roots) -> Self {
        Sync {
            home: home.into(),
            registry: VolumeRegistry::with_root(volumes_in(home)),
            credentials,
            roots,
        }
    }

    fn cloud(&self) -> Result<Cloud> {
        Cloud::open(&self.home, &*self.credentials, &self.roots)
    }

    /// The volume `name` and its link, which this device made.
    fn linked(&self, name: &str) -> Result<(SharedVolume, Link)> {
        let volume = self.registry.shared(name)?;
        let link = volume.link()?.ok_or_else(|| {
            Error::Off(format!(
                "volume '{name}' is not linked to the cloud. Link it with: nanosb volume link '{name}'"
            ))
        })?;
        Ok((volume, link))
    }

    /// [`Sync::linked`], and the way to the cloud: all three switches are on.
    fn shared(&self, name: &str) -> Result<(SharedVolume, Link, Cloud)> {
        let (volume, link) = self.linked(name)?;
        let cloud = self.cloud()?;
        match link.device == cloud.device.id {
            true => Ok((volume, link, cloud)),
            false => Err(Error::Off(format!(
                "volume '{name}' is linked to another account"
            ))),
        }
    }

    /// Link the volume `name` to a new one in the cloud, called `cloud_name`. It never
    /// joins two that exist (C2). `secrets`: the files that look like secrets, which the
    /// user was told of.
    pub fn link(&self, name: &str, cloud_name: &str, secrets: Vec<String>) -> Result<()> {
        let volume = self.registry.shared(name)?;
        if volume.link()?.is_some() {
            return Err(Error::Not(format!("volume '{name}' is linked already")));
        }
        let cloud = self.cloud()?;
        let info = self.registry.get(name)?;
        let disk_gib = info.quota_bytes.unwrap_or_default().div_ceil(GIB).max(1);
        let made = match cloud.link_new(cloud_name, info.home_of.is_some(), disk_gib) {
            Err(Error::NameTaken(_)) => match self.left_behind(&cloud, cloud_name)? {
                Some(ours) => ours,
                None => {
                    return Err(Error::NameTaken(format!(
                        "the cloud has a volume '{cloud_name}' already, and two volumes are never joined. \
                         Either link this one under another name (nanosb volume link '{name}' --as NAME), \
                         or bring the other one here (nanosb volume pull ID --as NAME)"
                    )))
                }
            },
            made => made?,
        };
        let link = Link::new(made.id, cloud.device.id);
        Ok(volume.set_link(&Link { secrets, ..link })?)
    }

    /// A volume of this name that an earlier link of this device made, whose answer was
    /// lost: nothing was ever saved to it, and no volume here is linked to it.
    fn left_behind(&self, cloud: &Cloud, name: &str) -> Result<Option<CloudVolume>> {
        let known = self.links()?;
        Ok(cloud.volumes()?.into_iter().find(|v| {
            v.name.to_lowercase() == name.to_lowercase()
                && v.current().is_none()
                && v.is_written_by(cloud.device.id)
                && !known.iter().any(|(_, link)| link.volume == v.id)
        }))
    }

    /// The volumes of this device that are linked.
    pub fn links(&self) -> Result<Vec<(String, Link)>> {
        let mut out = Vec::new();
        for info in self.registry.list().into_iter().filter(|v| v.managed) {
            if let Some(link) = self.registry.shared(&info.name)?.link()? {
                out.push((info.name, link));
            }
        }
        Ok(out)
    }

    /// End the link of `name`. Both volumes stay.
    pub fn unlink(&self, name: &str) -> Result<()> {
        let (volume, link, cloud) = self.shared(name)?;
        match cloud.unlink(link.volume) {
            // Gone already.
            Ok(()) | Err(Error::NotFound) => Ok(volume.end_link(None)?),
            Err(e) => Err(e),
        }
    }

    /// Send the version of `name` that waits. The reason why it did not get through is
    /// kept for the user.
    pub fn push(&self, name: &str, progress: Progress<'_>) -> Result<Pushed> {
        let (volume, link, cloud) = self.shared(name)?;
        let pushed = self.push_linked(&volume, &link, &cloud, progress);
        let ended = match pushed {
            Err(Error::LostRight(_)) => self.lost(&volume)?,
            Err(Error::NotFound) => gone(&volume)?,
            // Turned off meanwhile: that is no problem of this volume.
            Err(e @ Error::Off(_)) => return Err(e),
            Err(e) => {
                volume.change_link(|l| l.problem = Some(e.to_string()))?;
                return Err(e);
            }
            Ok(pushed) => return Ok(pushed),
        };
        Ok(Pushed::Ended(ended))
    }

    /// Somebody else has the right to write now.
    fn lost(&self, volume: &SharedVolume) -> Result<String> {
        let name = volume.name();
        let copied = volume.keep_as_copy(&self.home, &self.registry)?;
        let notice = volume.link()?.and_then(|l| l.notice);
        Ok(copied.or(notice).unwrap_or_else(|| {
            format!("volume '{name}' is written somewhere else now, and this device may not write to it")
        }))
    }

    fn push_linked(
        &self,
        volume: &SharedVolume,
        link: &Link,
        cloud: &Cloud,
        progress: Progress<'_>,
    ) -> Result<Pushed> {
        let Some(waiting) = &link.waiting else {
            return Ok(Pushed::UpToDate);
        };
        if !link.writes {
            return Err(Error::LostRight("this device does not write".into()));
        }
        let blobs = Blobs::open(cloud, link.volume, true)?;
        let (generation, current) = blobs.state();
        let mut base = link.base;
        let mut sending = link.sending.clone();
        if let Some(sent) = sending.take_if(|s| Some(s.checkpoint) == current) {
            // The last save was accepted, and its answer lost.
            base = current;
            volume.change_link(|l| l.is_saved(current, sent.version.changes))?;
            if sent.version == *waiting {
                return Ok(Pushed::Saved {
                    bytes: 0,
                    new_secrets: Vec::new(),
                });
            }
        }
        if current != base {
            return Err(Error::LostRight("the volume has moved on".into()));
        }
        // One that was cut short goes on under its name.
        let mut checkpoint = match sending {
            Some(s) if s.version == *waiting && s.previous == base => s.checkpoint,
            _ => Uuid::now_v7(),
        };
        let versions = volume.checkpoints()?;
        let version = versions.iter().find(|v| v.id == waiting.version);
        let version = version.ok_or_else(|| {
            Error::Not("the version that should be sent is gone; the next one is sent".into())
        })?;
        let (copy, found) = self.clean_copy(volume, version, link.volume)?;
        let mut new_secrets = Vec::new();
        volume.change_link(|l| new_secrets = l.found_secrets(found))?;
        let (mut sent, mut list_is_ours) = (0, false);
        for left in (0..UPLOADS).rev() {
            volume.change_link(|l| {
                l.sending = Some(Sending {
                    checkpoint,
                    version: waiting.clone(),
                    previous: base,
                })
            })?;
            let metadata = metadata(link.volume, checkpoint, base, version, copy.bytes);
            let saved = blobs.sending(progress, |store| {
                let keys = blobs.keys();
                nanosb_volume::save(store, &keys, &copy.path, metadata.clone(), Scope::Full)
            });
            match saved {
                Ok(saved) => {
                    sent += saved.new_bytes;
                    list_is_ours = true;
                }
                // The list went up before this was cut short. All its blocks did before
                // it, and it is of the same version and the same checkpoint before that.
                Err(nanosb_volume::Error::CheckpointExists(_)) => {}
                Err(e) => return Err(e.into()),
            }
            let save = Save {
                generation,
                checkpoint_id: checkpoint,
                previous: base,
                stored_bytes: blobs.asked_bytes(),
                reason: metadata.reason,
            };
            match cloud.save(link.volume, &save) {
                Err(Error::BlocksMissing(ids)) if left > 0 => {
                    blobs.forget(&ids);
                    // Cleaning gives a few other blocks each time, so what an earlier copy
                    // lacks may not be in this one: it gets a list of its own.
                    if !list_is_ours {
                        checkpoint = Uuid::now_v7();
                    }
                }
                answer => {
                    answer?;
                    break;
                }
            }
        }
        volume.change_link(|l| l.is_saved(Some(checkpoint), waiting.changes))?;
        Ok(Pushed::Saved {
            bytes: sent,
            new_secrets,
        })
    }

    /// A private copy of `version` without what was deleted, and the files in it that look
    /// like secrets. Only this copy is ever sent.
    fn clean_copy(
        &self,
        volume: &SharedVolume,
        version: &VolumeCheckpointInfo,
        id: Uuid,
    ) -> Result<(Copy, Vec<String>)> {
        let dir = copies(&self.home);
        fs::create_dir_all(&dir).map_err(Error::io(&dir))?;
        let path = dir.join(format!("{id}.raw"));
        let copy = Copy {
            // The file of a disk that was full once can be shorter than the disk.
            bytes: volume.size()?.max(version.disk_bytes),
            path,
        };
        let disk = volume.version_disk(&version.id);
        copy.remove()?;
        nanosb_platform::sparse::copy_sparse(&disk, &copy.path).map_err(Error::io(&disk))?;
        runtime_config::mend_disk(&copy.path, copy.bytes).map_err(Error::io(&copy.path))?;
        let found = clean(&self.home, &copy.path)?;
        Ok((copy, found.paths))
    }

    /// Give the right to write to the cloud, after everything was sent. The id of the
    /// volume there.
    pub fn hand_over(&self, name: &str) -> Result<Uuid> {
        let (volume, link, cloud) = self.shared(name)?;
        if !link.writes {
            return Err(Error::Not(format!(
                "volume '{name}' is in the cloud already"
            )));
        }
        // First, so that no sandbox starts with it meanwhile.
        volume.change_link(|l| l.writes = false)?;
        let given = self.give_back(&volume, &cloud);
        if given.is_err() {
            volume.change_link(|l| l.writes = true)?;
        }
        given.map(|()| link.volume)
    }

    fn give_back(&self, volume: &SharedVolume, cloud: &Cloud) -> Result<()> {
        let name = volume.name();
        let link = volume.link()?.ok_or(Error::NotFound)?;
        if volume.in_use()? {
            return Err(Error::Not(format!(
                "volume '{name}' is in use: stop its sandbox first"
            )));
        }
        if link.is_unsaved() {
            return Err(Error::Not(format!(
                "volume '{name}' changed after it was saved: push it again"
            )));
        }
        let now = cloud.volume(link.volume)?;
        match now.is_written_by(cloud.device.id) {
            true => cloud.give_back(link.volume, now.generation).map(|_| ()),
            // It was given back before, and the answer lost.
            false => Ok(()),
        }
    }

    /// Continue on this device: bring the volume `what`, by its name here or its id in
    /// the cloud, and take the right to write. `new_name` is for one that is not here
    /// yet. What the user should know.
    pub fn pull(
        &self,
        what: &str,
        new_name: Option<&str>,
        take_over: bool,
        progress: Progress<'_>,
    ) -> Result<String> {
        let Some(name) = self.name_here(what)? else {
            return self.pull_new(what, new_name, take_over, progress);
        };
        if new_name.is_some() {
            return Err(Error::Not(format!(
                "that volume is here already, as '{name}'"
            )));
        }
        self.pull_here(&name, take_over, progress)
    }

    /// The name on this device of the volume `what`, given by that name or by its id in
    /// the cloud. `None`: it is not here.
    pub fn name_here(&self, what: &str) -> Result<Option<String>> {
        let Ok(id) = Uuid::parse_str(what) else {
            return Ok(Some(what.into()));
        };
        let mut links = self.links()?.into_iter();
        Ok(links.find(|(_, l)| l.volume == id).map(|(name, _)| name))
    }

    fn pull_here(&self, name: &str, take_over: bool, progress: Progress<'_>) -> Result<String> {
        let (volume, link, cloud) = self.shared(name)?;
        let now = match cloud.volume(link.volume) {
            // Unlinked in the cloud, or deleted.
            Err(Error::NotFound) => match cloud.link(link.volume) {
                Err(Error::NotFound) => return gone(&volume),
                linked => linked?,
            },
            now => now?,
        };
        let writes = now.is_written_by(cloud.device.id);
        if writes && now.current() == link.base {
            // (Its record can say otherwise when an answer was lost.)
            volume.change_link(|l| l.writes = true)?;
            return Ok(format!("volume '{name}' is written on this device already"));
        }
        if !writes {
            check_holder(&now, take_over)?;
        }
        if volume.in_use()? {
            return Err(Error::Not(format!(
                "volume '{name}' is in use on this device: stop its sandbox first"
            )));
        }
        // What only this device has is kept before its disk is replaced.
        let mut told = Vec::new();
        told.extend(volume.keep_as_copy(&self.home, &self.registry)?);
        let link = volume.change_link(|l| l.writes = false)?;
        if link.is_none_or(|l| l.is_unsaved()) {
            return Err(Error::Not(format!(
                "volume '{name}' is in use on this device"
            )));
        }
        if let Some(disk) = self.fetch(&cloud, &now, Some(&volume.disk()), progress)? {
            volume.replace_disk(&disk.path, || {
                volume.change_link(|l| {
                    let changes = l.changes;
                    l.is_saved(Some(disk.checkpoint), changes)
                })?;
                Ok(())
            })?;
            told.extend(disk.notice);
        }
        self.take(&volume, &cloud, &now, take_over)?;
        self.clean(now.id);
        told.insert(0, format!("volume '{name}' continues on this device"));
        let notice = told[1..].join(". ");
        volume.change_link(|l| l.notice = Some(notice).filter(|n| !n.is_empty()))?;
        Ok(told.join(". "))
    }

    fn pull_new(
        &self,
        id: &str,
        new_name: Option<&str>,
        take_over: bool,
        progress: Progress<'_>,
    ) -> Result<String> {
        let id = Uuid::parse_str(id).map_err(|_| Error::NotFound)?;
        let cloud = self.cloud()?;
        let was_linked = match cloud.volume(id) {
            Err(Error::NotFound) => false,
            known => known.map(|_| true)?,
        };
        // Only a linked device sees who writes.
        let now = cloud.link(id)?;
        let name = new_name.unwrap_or(&now.name);
        if let Err(refused) = self.check_new(&now, name, cloud.device.id, take_over) {
            if !was_linked {
                cloud.unlink(id)?;
            }
            return Err(refused);
        }
        let mut told = vec![format!("volume '{name}' continues on this device")];
        let link = |checkpoint, saved| Link {
            writes: false,
            base: checkpoint,
            saved,
            ..Link::new(id, cloud.device.id)
        };
        match self.fetch(&cloud, &now, None, progress)? {
            Some(disk) => {
                let link = link(Some(disk.checkpoint), 1);
                let adopted = |v: &SharedVolume| v.set_link(&link);
                self.registry.adopt(name, &disk.path, adopted)?;
                told.extend(disk.notice);
            }
            None => {
                return Err(Error::Not(format!(
                    "volume '{}' was never saved, so there is nothing to bring here",
                    now.name
                )))
            }
        }
        let volume = self.registry.shared(name)?;
        self.take(&volume, &cloud, &now, take_over)?;
        self.clean(id);
        Ok(told.join(". "))
    }

    /// Whether the volume `now` of the cloud can come here as `name`.
    fn check_new(
        &self,
        now: &CloudVolume,
        name: &str,
        device: Uuid,
        take_over: bool,
    ) -> Result<()> {
        // One folder on a file system that knows no capital letters.
        let same = |other: &str| other.to_lowercase() == name.to_lowercase();
        if self.registry.list().iter().any(|v| same(&v.name)) {
            return Err(Error::NameTaken(format!(
                "this device has a volume '{name}' already, and two volumes are never joined. \
                 Bring this one under another name: nanosb volume pull {} --as NAME",
                now.id
            )));
        }
        // It writes to it, but does not have it any more.
        match now.is_written_by(device) {
            true => Ok(()),
            false => check_holder(now, take_over),
        }
    }

    /// Take the right to write to what was downloaded.
    fn take(
        &self,
        volume: &SharedVolume,
        cloud: &Cloud,
        seen: &CloudVolume,
        take_over: bool,
    ) -> Result<()> {
        let base = volume.link()?.and_then(|l| l.base);
        let taken = match cloud.take(seen.id, seen.generation, take_over) {
            Err(Error::LostRight(_)) => {
                return Err(Error::Not(format!(
                    "volume '{}' changed in the cloud meanwhile: pull it again",
                    volume.name()
                )))
            }
            taken => taken?,
        };
        if taken.current() != base {
            return Err(Error::Not(format!(
                "volume '{}' was saved in the cloud meanwhile: pull it again",
                volume.name()
            )));
        }
        volume.change_link(|l| l.writes = true)?;
        Ok(())
    }

    fn incoming(&self, id: Uuid) -> PathBuf {
        cloud_dir(&self.home).join("incoming").join(id.to_string())
    }

    /// Remove what a download has left. Only space is lost when that fails.
    fn clean(&self, id: Uuid) {
        let dir = self.incoming(id);
        if let Err(e) = fs::remove_dir_all(&dir) {
            if e.kind() != std::io::ErrorKind::NotFound {
                eprintln!("nanosb: {} stays: {e}", dir.display());
            }
        }
    }

    /// Download the current checkpoint of `volume` to a new file, every block of it
    /// checked. `have` is the disk that this device has of it. `None`: it was never saved.
    fn fetch(
        &self,
        cloud: &Cloud,
        volume: &CloudVolume,
        have: Option<&Path>,
        progress: Progress<'_>,
    ) -> Result<Option<Fetched>> {
        let blobs = Blobs::open(cloud, volume.id, false)?;
        let (generation, Some(checkpoint)) = blobs.state() else {
            return Ok(None);
        };
        if generation != volume.generation {
            return Err(Error::Not(
                "the volume changed in the cloud meanwhile: pull it again".into(),
            ));
        }
        let keys = blobs.keys();
        let dir = self.incoming(volume.id);
        // Of a download that was cut short. Nobody else downloads this volume now.
        for left in ["disk.raw", "disk.raw.partial"] {
            match fs::remove_file(dir.join(left)) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                    return Err(Error::io(&dir)(e))
                }
                _ => {}
            }
        }
        let list = Checkpoint::load(&blobs, &keys, checkpoint)?;
        self.check_space(&blobs, &list)?;
        let lacks = nanosb_volume::missing(&keys, &list, have)?;
        let (path, blocks) = (dir.join("disk.raw"), dir.join("blocks"));
        let restore = || {
            let folder = DirStore::open(&blocks)?;
            blobs.fetch(&lacks, &folder, progress)?;
            let from = &blobs;
            let store = Kept { from, folder };
            let limit = blobs.disk_limit();
            nanosb_volume::restore(&store, &keys, checkpoint, limit, have, &path)
                .map_err(Error::from)
        };
        let metadata = match restore() {
            Err(Error::Checkpoint(nanosb_volume::Error::Damaged { .. })) => {
                // Perhaps only what an earlier download has left here.
                fs::remove_dir_all(&blocks).map_err(Error::io(&blocks))?;
                restore()?
            }
            restored => restored?,
        };
        let notice = (metadata.arch != arch()).then(|| {
            "It was used on another type of processor: programs that were installed there may need to be installed again".to_string()
        });
        Ok(Some(Fetched {
            path,
            checkpoint,
            notice,
        }))
    }

    /// Refuse a download that does not fit, before a file is made.
    fn check_space(&self, blobs: &Blobs<'_>, checkpoint: &Checkpoint) -> Result<()> {
        let blocks = checkpoint.blocks();
        let need: u64 = blocks
            .map(|(_, id)| BLOCK_BYTES as u64 + blobs.size_of(&id).unwrap_or_default())
            .sum();
        match nanosb_platform::sys::disk_free_bytes(&self.home) {
            Some(free) if free < need => Err(Error::Not(format!(
                "the volume needs up to {} MiB of free space, and this device has {} MiB",
                need >> 20,
                free >> 20
            ))),
            _ => Ok(()),
        }
    }
}

/// The cloud does not have the volume: end its link. What the user should know.
fn gone(volume: &SharedVolume) -> Result<String> {
    let notice = format!(
        "volume '{}' is not in the cloud any more, or this device was unlinked there. It is a volume of this device again, with all its files",
        volume.name()
    );
    volume.end_link(Some(notice.clone()))?;
    Ok(notice)
}

/// The private copies that are on their way.
fn copies(home: &Path) -> PathBuf {
    cloud_dir(home).join("outgoing")
}

/// Remove the copies that a process has left which was ended.
pub(crate) fn remove_copies(home: &Path) -> Result<()> {
    let dir = copies(home);
    match fs::remove_dir_all(&dir) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(Error::io(&dir)(e)),
        _ => Ok(()),
    }
}

/// A private copy of a disk. Its file goes with this.
struct Copy {
    path: PathBuf,
    bytes: u64,
}

impl Copy {
    fn remove(&self) -> Result<()> {
        match fs::remove_file(&self.path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(Error::io(&self.path)(e)),
            _ => Ok(()),
        }
    }
}

impl Drop for Copy {
    fn drop(&mut self) {
        // The next start of the process removes it then.
        if let Err(e) = self.remove() {
            eprintln!("nanosb: a copy stays: {e}");
        }
    }
}

struct Fetched {
    path: PathBuf,
    checkpoint: Uuid,
    notice: Option<String>,
}

/// Refuse a volume that somebody writes to, and say who. Another device can be taken
/// over from, a sandbox cannot.
fn check_holder(volume: &CloudVolume, take_over: bool) -> Result<()> {
    let Some(writer) = &volume.writer else {
        return Ok(());
    };
    let name = &volume.name;
    match writer.kind.as_str() {
        "device" if take_over => Ok(()),
        "device" => Err(Error::InUse(format!(
            "the device '{}' writes to volume '{name}'. Hand it over there (nanosb volume push '{name}' --hand-over). \
             If that device cannot be reached, continue from its last save with --take-over: \
             what it changed since then stays there, as a volume of its own",
            writer.name
        ))),
        _ => Err(Error::InUse(format!(
            "a sandbox in the cloud writes to volume '{name}': stop it first"
        ))),
    }
}

fn metadata(
    volume: Uuid,
    checkpoint: Uuid,
    previous: Option<Uuid>,
    version: &VolumeCheckpointInfo,
    disk_bytes: u64,
) -> Metadata {
    Metadata {
        checkpoint,
        volume,
        previous,
        disk_bytes,
        arch: arch(),
        uid: DEVELOPER,
        gid: DEVELOPER,
        created_at_ms: version.created_at_ms,
        reason: match version.reason {
            CheckpointReason::Stop => Reason::Stop,
            CheckpointReason::Manual => Reason::Manual,
        },
    }
}

/// Make sure that all of `volume`, which is linked, waits to be sent or is saved: with a
/// new version when no earlier one has everything.
pub fn wait_for_push(
    volume: &SharedVolume,
    flush: &dyn Fn() -> Option<String>,
) -> Result<Option<VolumeCheckpointInfo>> {
    let Some(link) = volume.link()? else {
        return Ok(None);
    };
    let waits = link.waiting.as_ref().map(|w| w.changes);
    if !volume.in_use()? && (!link.is_unsaved() || waits == Some(link.changes)) {
        return Ok(None);
    }
    Ok(Some(
        volume.checkpoint_to_send(CheckpointReason::Manual, flush)?,
    ))
}
