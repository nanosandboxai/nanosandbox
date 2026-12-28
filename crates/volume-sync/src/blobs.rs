//! The stored objects of a volume: Azure Blob Storage, reached directly with the
//! short-lived access that the API gives. The access can create, read and list, and
//! nothing here ever replaces or deletes an object.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::io;
use std::path::PathBuf;
use std::time::Duration;

use nanosb_volume::{BlockId, BlockStore, DirStore, Object, SetKeys};
use serde::Deserialize;
use ureq::http;
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::cloud::{Access, Cloud};
use crate::error::{Error, Result};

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

/// The objects of one volume, as a [`BlockStore`].
pub struct Blobs<'a> {
    cloud: &'a Cloud,
    volume: Uuid,
    write: bool,
    access: RefCell<Access>,
    /// The blocks that are in the storage, with their sizes.
    there: RefCell<HashMap<String, u64>>,
    /// The blocks that a save has asked for: those of the disk.
    asked: RefCell<HashSet<String>>,
    /// Told the size of each block that has passed.
    passed: &'a dyn Fn(u64),
}

impl<'a> Blobs<'a> {
    /// The objects of `volume`, with an access for it. Asks which blocks are there.
    pub fn open(
        cloud: &'a Cloud,
        volume: Uuid,
        write: bool,
        passed: &'a dyn Fn(u64),
    ) -> Result<Self> {
        let blobs = Blobs {
            cloud,
            volume,
            write,
            access: RefCell::new(cloud.access(volume, write)?),
            there: RefCell::default(),
            asked: RefCell::default(),
            passed,
        };
        *blobs.there.borrow_mut() = blobs.list()?;
        Ok(blobs)
    }

    pub fn keys(&self) -> SetKeys {
        let access = self.access.borrow();
        SetKeys::derive(&access.key, access.set)
    }

    /// The generation and the current checkpoint.
    pub fn state(&self) -> (i64, Option<Uuid>) {
        let access = self.access.borrow();
        (access.generation, access.checkpoint)
    }

    /// The largest disk that the volume may have.
    pub fn disk_limit(&self) -> u64 {
        self.access.borrow().disk_bytes
    }

    /// What the blocks take that a save has asked for.
    pub fn asked_bytes(&self) -> u64 {
        let there = self.there.borrow();
        let asked = self.asked.borrow();
        asked.iter().filter_map(|id| there.get(id)).sum()
    }

    /// What the block takes in the storage, if it is there.
    pub fn size_of(&self, id: &BlockId) -> Option<u64> {
        self.there.borrow().get(&id.to_string()).copied()
    }

    /// The API did not find these blocks: the next save uploads them again.
    pub fn forget(&self, ids: &[String]) {
        let mut there = self.there.borrow_mut();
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
            let url = {
                let access = self.access.borrow();
                let container = access.container_url.as_str().trim_end_matches('/');
                let sas = access.sas.reveal();
                Zeroizing::new(format!("{container}{name}?{query}{sas}"))
            };
            match f(&url) {
                Err(Error::AccessEnded) if !renewed => {
                    self.renew()?;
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

    fn renew(&self) -> Result<()> {
        let new = self.cloud.access(self.volume, self.write)?;
        let state = (new.generation, new.checkpoint);
        if self.write && state != self.state() {
            return Err(Error::LostRight("the volume has moved on".into()));
        }
        *self.access.borrow_mut() = new;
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
        let there = self.there.borrow().contains_key(&id);
        self.asked.borrow_mut().insert(id);
        Ok(there)
    }

    fn put(&self, id: &BlockId, object: &[u8]) -> nanosb_volume::Result<()> {
        let id = id.to_string();
        let name = block_name(&id);
        self.create(&name, object).map_err(|e| through(&name, e))?;
        let size = object.len() as u64;
        self.there.borrow_mut().insert(id, size);
        (self.passed)(size);
        Ok(())
    }

    fn get(&self, id: &BlockId) -> nanosb_volume::Result<Vec<u8>> {
        let name = block_name(&id.to_string());
        let object = self.read(&name).map_err(|e| through(&name, e))?;
        let object = object.ok_or(nanosb_volume::Error::Missing(Object::Block(*id)))?;
        (self.passed)(object.len() as u64);
        Ok(object)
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
