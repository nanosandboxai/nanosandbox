//! The stored objects of a volume: Azure Blob Storage, reached directly with the
//! short-lived access that the API gives. The access can create, read and list, and
//! nothing here ever replaces or deletes an object.

use std::collections::{HashMap, HashSet};
use std::io;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{sync_channel, Receiver, SyncSender};
use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use nanosb_volume::{BlockId, BlockStore, DirStore, Object, SetKeys};
use serde::Deserialize;
use ureq::http;
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::cloud::{Access, Cloud};
use crate::error::{Error, Result};
use crate::secret::Secret;

/// The largest object: the list of a disk of 1 TiB.
const MAX_OBJECT: u64 = 64 << 20;
/// The largest page of names (5,000 of them).
const MAX_PAGE: u64 = 32 << 20;
/// How long to wait before each further try of one object.
const TRIES: [Duration; 3] = [
    Duration::from_millis(500),
    Duration::from_secs(2),
    Duration::from_secs(5),
];

/// How many blocks pass at once. Each is held in memory, so this bounds that too: about
/// 1 MiB for each, and two more that wait to be sent.
pub(crate) const AT_ONCE: usize = 8;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The objects of one volume, as a [`BlockStore`]. [`Blobs::sending`] and
/// [`Blobs::fetch`] move many at once.
pub struct Blobs<'a> {
    cloud: &'a Cloud,
    volume: Uuid,
    write: bool,
    access: Mutex<Access>,
    /// The blocks that are in the storage, with their sizes.
    there: Mutex<HashMap<String, u64>>,
    /// The blocks that a save has asked for: those of the disk.
    asked: Mutex<HashSet<String>>,
}

impl<'a> Blobs<'a> {
    /// The objects of `volume`, with an access for it. Asks which blocks are there.
    pub fn open(cloud: &'a Cloud, volume: Uuid, write: bool) -> Result<Self> {
        let blobs = Blobs {
            cloud,
            volume,
            write,
            access: Mutex::new(cloud.access(volume, write)?),
            there: Mutex::default(),
            asked: Mutex::default(),
        };
        *lock(&blobs.there) = blobs.list()?;
        Ok(blobs)
    }

    pub fn keys(&self) -> SetKeys {
        let access = lock(&self.access);
        SetKeys::derive(&access.key, access.set)
    }

    /// The generation and the current checkpoint.
    pub fn state(&self) -> (i64, Option<Uuid>) {
        let access = lock(&self.access);
        (access.generation, access.checkpoint)
    }

    /// The largest disk that the volume may have.
    pub fn disk_limit(&self) -> u64 {
        lock(&self.access).disk_bytes
    }

    /// What the blocks take that a save has asked for.
    pub fn asked_bytes(&self) -> u64 {
        let there = lock(&self.there);
        let asked = lock(&self.asked);
        asked.iter().filter_map(|id| there.get(id)).sum()
    }

    /// What the block takes in the storage, if it is there.
    pub fn size_of(&self, id: &BlockId) -> Option<u64> {
        lock(&self.there).get(&id.to_string()).copied()
    }

    /// The API did not find these blocks: the next save uploads them again.
    pub fn forget(&self, ids: &[String]) {
        let mut there = lock(&self.there);
        for id in ids {
            there.remove(id);
        }
    }

    /// Do `f` with an address that has the access. An access that has ended is replaced
    /// once, and what can pass is tried again a few times.
    fn with_access<T>(&self, name: &str, query: &str, f: impl Fn(&str) -> Result<T>) -> Result<T> {
        let mut renewed = false;
        let mut waits = TRIES.iter();
        loop {
            let (url, used) = {
                let access = lock(&self.access);
                let container = access.container_url.as_str().trim_end_matches('/');
                let sas = access.sas.reveal();
                let url = Zeroizing::new(format!("{container}{name}?{query}{sas}"));
                (url, access.sas.clone())
            };
            match f(&url) {
                Err(Error::AccessEnded) if !renewed => {
                    self.renew(&used)?;
                    renewed = true;
                }
                Err(e @ Error::Unreachable(_)) => match waits.next() {
                    Some(wait) => std::thread::sleep(*wait),
                    None => return Err(e),
                },
                other => return other,
            }
        }
    }

    /// Replace the access `used`, unless somebody else did so meanwhile.
    fn renew(&self, used: &Secret) -> Result<()> {
        let mut access = lock(&self.access);
        if access.sas.reveal() != used.reveal() {
            return Ok(());
        }
        let new = self.cloud.access(self.volume, self.write)?;
        let state = (new.generation, new.checkpoint);
        if self.write && state != (access.generation, access.checkpoint) {
            return Err(Error::LostRight("the volume has moved on".into()));
        }
        *access = new;
        Ok(())
    }

    fn send(&self, request: http::Request<&[u8]>, limit: u64) -> Result<Answer> {
        let (status, headers, body) = self.cloud.net.send(request, limit)?;
        let code = headers.get("x-ms-error-code");
        let code = code.and_then(|v| v.to_str().ok()).unwrap_or_default();
        let place = "the storage of the volumes";
        match status.as_u16() {
            200..=299 => Ok(Answer::Body(body)),
            404 => Ok(Answer::Nothing),
            409 | 412 => Ok(Answer::Exists),
            401 | 403 => Err(Error::AccessEnded),
            408 | 429 | 500..=599 => Err(Error::Unreachable(format!(
                "{place} cannot answer now: {status} {code}"
            ))),
            _ => Err(Error::Refused(format!("{place} answered {status} {code}"))),
        }
    }

    fn list(&self) -> Result<HashMap<String, u64>> {
        let mut all = HashMap::new();
        let mut marker = String::new();
        loop {
            let query: String = url::form_urlencoded::Serializer::new(String::new())
                .append_pair("restype", "container")
                .append_pair("comp", "list")
                .append_pair("prefix", "blocks/")
                .append_pair("marker", &marker)
                .finish();
            let page = self.with_access("", &format!("{query}&"), |url| {
                match self.send(request("GET", url)?.body(&[][..]).map_err(bad)?, MAX_PAGE)? {
                    Answer::Body(body) => Ok(body),
                    _ => Err(Error::Refused(
                        "the storage has no place for this volume".into(),
                    )),
                }
            })?;
            let next = read_page(&page, &mut all).ok_or_else(|| {
                Error::Refused("the storage sent a list that cannot be read".into())
            })?;
            match next.is_empty() || next == marker {
                true => return Ok(all),
                false => marker = next,
            }
        }
    }

    /// Store an object. `false`: one of this name is there, and stays.
    fn create(&self, name: &str, object: &[u8]) -> Result<bool> {
        self.with_access(name, "", |url| {
            let request = request("PUT", url)?
                .header("x-ms-blob-type", "BlockBlob")
                .header("If-None-Match", "*")
                .header("Content-Type", "application/octet-stream")
                .body(object)
                .map_err(bad)?;
            let answer = match self.send(request, MAX_PAGE) {
                // An access that only creates is refused for a name that is taken, just as
                // one that has ended is. Reading the name tells the two apart.
                Err(Error::AccessEnded) => {
                    let head = self::request("HEAD", url)?.body(&[][..]).map_err(bad)?;
                    match self.send(head, MAX_PAGE)? {
                        Answer::Body(_) => Answer::Exists,
                        _ => return Err(Error::AccessEnded),
                    }
                }
                answer => answer?,
            };
            match answer {
                Answer::Body(_) => Ok(true),
                Answer::Exists => Ok(false),
                Answer::Nothing => Err(Error::Refused(
                    "the storage has no place for this volume".into(),
                )),
            }
        })
    }

    fn read(&self, name: &str) -> Result<Option<Vec<u8>>> {
        self.with_access(name, "", |url| {
            let request = request("GET", url)?.body(&[][..]).map_err(bad)?;
            match self.send(request, MAX_OBJECT)? {
                Answer::Body(mut body) => Ok(Some(std::mem::take(&mut *body))),
                Answer::Nothing => Ok(None),
                Answer::Exists => Err(Error::Refused("the storage did not send an object".into())),
            }
        })
    }
}

enum Answer {
    Body(Zeroizing<Vec<u8>>),
    Exists,
    Nothing,
}

fn request(method: &str, url: &str) -> Result<http::request::Builder> {
    let uri: http::Uri = url.parse().map_err(|_| bad(()))?;
    Ok(http::Request::builder().method(method).uri(uri))
}

/// Without the reason, which can name the address with its access.
fn bad<E>(_: E) -> Error {
    Error::Refused("the address of the storage is not valid".into())
}

/// Read a page of names into `all`, by their last part. Where the next page starts, ""
/// for none, and `None` when the page cannot be read.
fn read_page(page: &[u8], all: &mut HashMap<String, u64>) -> Option<String> {
    #[derive(Deserialize)]
    #[serde(rename_all = "PascalCase")]
    struct EnumerationResults {
        blobs: List,
        next_marker: Option<String>,
    }
    #[derive(Deserialize)]
    struct List {
        #[serde(default, rename = "Blob")]
        blobs: Vec<Blob>,
    }
    #[derive(Deserialize)]
    #[serde(rename_all = "PascalCase")]
    struct Blob {
        name: String,
        properties: Properties,
    }
    #[derive(Deserialize)]
    struct Properties {
        #[serde(rename = "Content-Length")]
        size: u64,
    }
    let page: EnumerationResults = quick_xml::de::from_reader(page).ok()?;
    for blob in page.blobs.blobs {
        let id = blob.name.rsplit('/').next()?.to_string();
        all.insert(id, blob.properties.size);
    }
    Some(page.next_marker.unwrap_or_default())
}

fn block_name(id: &str) -> String {
    format!("/blocks/{}/{id}", &id[..2])
}

fn list_name(checkpoint: Uuid) -> String {
    format!("/lists/{checkpoint}")
}

/// Our errors as those of a store ([`Error::from`] turns them back).
fn through(name: &str, e: Error) -> nanosb_volume::Error {
    nanosb_volume::Error::Io {
        path: PathBuf::from(name),
        source: io::Error::other(e),
    }
}

impl BlockStore for Blobs<'_> {
    fn has(&self, id: &BlockId) -> nanosb_volume::Result<bool> {
        let id = id.to_string();
        let there = lock(&self.there).contains_key(&id);
        lock(&self.asked).insert(id);
        Ok(there)
    }

    fn put(&self, id: &BlockId, object: &[u8]) -> nanosb_volume::Result<()> {
        let id = id.to_string();
        let name = block_name(&id);
        self.create(&name, object).map_err(|e| through(&name, e))?;
        lock(&self.there).insert(id, object.len() as u64);
        Ok(())
    }

    fn get(&self, id: &BlockId) -> nanosb_volume::Result<Vec<u8>> {
        let name = block_name(&id.to_string());
        let object = self.read(&name).map_err(|e| through(&name, e))?;
        object.ok_or(nanosb_volume::Error::Missing(Object::Block(*id)))
    }

    fn put_list(&self, checkpoint: Uuid, object: &[u8]) -> nanosb_volume::Result<()> {
        let name = list_name(checkpoint);
        match self.create(&name, object) {
            Ok(true) => Ok(()),
            Ok(false) => Err(nanosb_volume::Error::CheckpointExists(checkpoint)),
            Err(e) => Err(through(&name, e)),
        }
    }

    fn get_list(&self, checkpoint: Uuid) -> nanosb_volume::Result<Vec<u8>> {
        let name = list_name(checkpoint);
        let object = self.read(&name).map_err(|e| through(&name, e))?;
        object.ok_or(nanosb_volume::Error::Missing(Object::List(checkpoint)))
    }
}

impl Blobs<'_> {
    /// Do `save` with a store that uploads [`AT_ONCE`] blocks at a time. `passed` is told
    /// the bytes that have arrived.
    pub fn sending<T>(
        &self,
        passed: &dyn Fn(u64),
        save: impl FnOnce(&Sending<'_>) -> nanosb_volume::Result<T>,
    ) -> nanosb_volume::Result<T> {
        // Nothing waits in it: `put` returns when somebody has taken the block.
        let (give, take) = sync_channel::<Block>(0);
        let (take, under_way) = (Mutex::new(take), UnderWay::default());
        std::thread::scope(|threads| {
            for _ in 0..AT_ONCE {
                threads.spawn(|| self.send_blocks(&take, &under_way));
            }
            // It holds the only way to give blocks, so the threads end with it.
            save(&Sending {
                blobs: self,
                give,
                under_way: &under_way,
                passed,
            })
        })
    }

    fn send_blocks(&self, take: &Mutex<Receiver<Block>>, under_way: &UnderWay) {
        loop {
            let next = lock(take).recv();
            let Ok((id, object)) = next else { return };
            // After a failure the rest is dropped: the next save goes on.
            let failed = lock(&under_way.failed).is_some();
            let sent = match failed {
                true => Ok(()),
                false => self.put(&id, &object),
            };
            match sent {
                Ok(()) if !failed => {
                    let size = object.len() as u64;
                    under_way.passed.fetch_add(size, Ordering::SeqCst);
                }
                Ok(()) => {}
                Err(e) => {
                    lock(&under_way.failed).get_or_insert(e);
                }
            }
            *lock(&under_way.left) -= 1;
            under_way.ended.notify_all();
        }
    }

    /// Download `blocks` into `folder`, [`AT_ONCE`] at a time. Those that are there
    /// already are not asked for.
    pub fn fetch(&self, blocks: &[BlockId], folder: &DirStore, passed: &dyn Fn(u64)) -> Result<()> {
        let (next, failed) = (AtomicUsize::new(0), Mutex::new(None));
        let (tell, told) = std::sync::mpsc::channel();
        std::thread::scope(|threads| {
            for _ in 0..AT_ONCE {
                let (tell, next, failed) = (tell.clone(), &next, &failed);
                threads.spawn(move || {
                    while lock(failed).is_none() {
                        let at = next.fetch_add(1, Ordering::SeqCst);
                        let Some(id) = blocks.get(at) else { return };
                        match self.fetch_one(id, folder) {
                            // (Nobody stops listening before the threads end.)
                            Ok(size) => drop(tell.send(size)),
                            Err(e) => drop(lock(failed).get_or_insert(e)),
                        }
                    }
                });
            }
            drop(tell);
            told.iter().for_each(passed);
        });
        match failed.into_inner().unwrap_or_else(PoisonError::into_inner) {
            Some(e) => Err(e.into()),
            None => Ok(()),
        }
    }

    fn fetch_one(&self, id: &BlockId, folder: &DirStore) -> nanosb_volume::Result<u64> {
        if folder.has(id)? {
            return Ok(0);
        }
        let object = self.get(id)?;
        folder.put(id, &object)?;
        Ok(object.len() as u64)
    }
}

/// A block with its object.
type Block = (BlockId, Vec<u8>);

/// The blocks that were given to the threads and are not in the storage yet.
#[derive(Default)]
struct UnderWay {
    left: Mutex<usize>,
    ended: Condvar,
    passed: AtomicU64,
    /// The first error.
    failed: Mutex<Option<nanosb_volume::Error>>,
}

/// Uploads blocks in the background, and the list when all of them are there. So a list
/// still comes after its blocks, though `put` returns before a block has arrived.
pub struct Sending<'a> {
    blobs: &'a Blobs<'a>,
    give: SyncSender<Block>,
    under_way: &'a UnderWay,
    passed: &'a dyn Fn(u64),
}

impl Sending<'_> {
    fn check(&self) -> nanosb_volume::Result<()> {
        let passed = self.under_way.passed.swap(0, Ordering::SeqCst);
        if passed > 0 {
            (self.passed)(passed);
        }
        lock(&self.under_way.failed).take().map_or(Ok(()), Err)
    }
}

impl BlockStore for Sending<'_> {
    fn has(&self, id: &BlockId) -> nanosb_volume::Result<bool> {
        self.blobs.has(id)
    }

    fn put(&self, id: &BlockId, object: &[u8]) -> nanosb_volume::Result<()> {
        self.check()?;
        *lock(&self.under_way.left) += 1;
        self.give
            .send((*id, object.to_vec()))
            .map_err(|_| through("", Error::Not("the upload has ended".into())))
    }

    fn get(&self, id: &BlockId) -> nanosb_volume::Result<Vec<u8>> {
        self.blobs.get(id)
    }

    fn put_list(&self, checkpoint: Uuid, object: &[u8]) -> nanosb_volume::Result<()> {
        let left = lock(&self.under_way.left);
        let done = self.under_way.ended.wait_while(left, |left| *left > 0);
        drop(done.unwrap_or_else(PoisonError::into_inner));
        self.check()?;
        self.blobs.put_list(checkpoint, object)
    }

    fn get_list(&self, checkpoint: Uuid) -> nanosb_volume::Result<Vec<u8>> {
        self.blobs.get_list(checkpoint)
    }
}

/// Blobs that keep what they fetch in a folder, still encrypted, so that a download
/// that was cut short goes on where it was.
pub struct Kept<'a> {
    pub from: &'a Blobs<'a>,
    pub folder: DirStore,
}

impl BlockStore for Kept<'_> {
    fn has(&self, id: &BlockId) -> nanosb_volume::Result<bool> {
        self.folder.has(id)
    }

    fn put(&self, id: &BlockId, object: &[u8]) -> nanosb_volume::Result<()> {
        self.folder.put(id, object)
    }

    fn get(&self, id: &BlockId) -> nanosb_volume::Result<Vec<u8>> {
        if self.folder.has(id)? {
            return self.folder.get(id);
        }
        let object = self.from.get(id)?;
        self.folder.put(id, &object)?;
        Ok(object)
    }

    fn put_list(&self, checkpoint: Uuid, object: &[u8]) -> nanosb_volume::Result<()> {
        self.folder.put_list(checkpoint, object)
    }

    fn get_list(&self, checkpoint: Uuid) -> nanosb_volume::Result<Vec<u8>> {
        self.from.get_list(checkpoint)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PAGE: &str = r#"<?xml version="1.0" encoding="utf-8"?><EnumerationResults ServiceEndpoint="https://x/"><Prefix>blocks/</Prefix><Blobs><Blob><Name>blocks/ab/abcd</Name><Properties><Etag>0x1</Etag><Content-Length>12</Content-Length></Properties></Blob><Blob><Name>blocks/cd/cdef</Name><Properties><Content-Length>7</Content-Length></Properties></Blob></Blobs><NextMarker>next&amp;x</NextMarker></EnumerationResults>"#;

    #[test]
    fn a_page_of_names() {
        let mut all = HashMap::new();
        let last = PAGE.replace("<NextMarker>next&amp;x</NextMarker>", "<NextMarker />");
        assert_eq!(read_page(last.as_bytes(), &mut all).as_deref(), Some(""));
        assert_eq!(all.len(), 2);
        assert_eq!((all["abcd"], all["cdef"]), (12, 7));
        let mut all = HashMap::new();
        let next = read_page(PAGE.as_bytes(), &mut all);
        assert_eq!(next.as_deref(), Some("next&x"));
        // Half a page says that blocks are missing, not that they are there.
        for bad in ["", "x", &PAGE[..PAGE.len() - 30], "<html></html>"] {
            assert_eq!(
                read_page(bad.as_bytes(), &mut HashMap::new()),
                None,
                "{bad}"
            );
        }
        let no_size = PAGE.replace("Content-Length", "Length");
        assert_eq!(read_page(no_size.as_bytes(), &mut HashMap::new()), None);
    }
}
