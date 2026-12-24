//! Turns one log file into the objects that are archived for it.

use crate::ocsf::{class_uid, to_ocsf, OcsfContext};
use crate::{sha_hex, ExportError};
use nanosb_monitor::StoredEvent;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::io::{self, BufRead, Read};
use std::path::Path;

pub const MANIFEST_VERSION: u32 = 1;
const ZSTD_LEVEL: i32 = 6;

/// What is known about a run of log lines without trusting any of them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Chain {
    pub first_seq: u64,
    pub last_seq: u64,
    /// `prev` of the first readable line.
    pub prev: String,
    /// SHA-256 of the last line.
    pub last_hash: String,
    pub events: u64,
    /// Every line parses, links to its predecessor and has the next seq.
    pub ok: bool,
}

/// Walks complete lines. `None` when no line can be read as an event.
pub fn walk_chain(content: &[u8], mut each: impl FnMut(&StoredEvent, &str)) -> Option<Chain> {
    let mut chain: Option<Chain> = None;
    let mut damaged = false;
    let mut last_hash = String::new();
    for line in content.split_inclusive(|b| *b == b'\n') {
        let line = line.strip_suffix(b"\n").unwrap_or(line);
        let hash = sha_hex(line);
        match serde_json::from_slice::<StoredEvent>(line) {
            Err(_) => damaged = true,
            Ok(ev) => {
                match chain.as_mut() {
                    None => {
                        chain = Some(Chain {
                            first_seq: ev.seq,
                            last_seq: ev.seq,
                            prev: ev.prev.clone(),
                            last_hash: String::new(),
                            events: 1,
                            ok: true,
                        });
                    }
                    Some(c) => {
                        if ev.prev != last_hash || Some(ev.seq) != c.last_seq.checked_add(1) {
                            damaged = true;
                        }
                        c.last_seq = ev.seq;
                        c.events += 1;
                    }
                }
                each(&ev, &hash);
            }
        }
        last_hash = hash;
    }
    chain.map(|c| Chain {
        last_hash,
        ok: !damaged,
        ..c
    })
}

/// Identifies the state of a log file without reading all of it. The first line
/// holds the epoch, time and chain link, so a re-created sandbox differs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileId {
    pub first_line: String,
    pub len: u64,
}

impl FileId {
    /// `None` for a file without a complete line.
    pub fn of(path: &Path) -> io::Result<Option<Self>> {
        let file = std::fs::File::open(path)?;
        let len = file.metadata()?.len();
        let mut line = Vec::new();
        io::BufReader::new(file.take(len)).read_until(b'\n', &mut line)?;
        Ok((line.pop() == Some(b'\n')).then(|| Self {
            first_line: sha_hex(&line),
            len,
        }))
    }
}

/// The complete lines of the file as it was when `id` was taken.
pub fn read_content(path: &Path, id: &FileId) -> io::Result<Vec<u8>> {
    let mut buf = Vec::new();
    std::fs::File::open(path)?
        .take(id.len)
        .read_to_end(&mut buf)?;
    let keep = buf.iter().rposition(|b| *b == b'\n').map_or(0, |p| p + 1);
    buf.truncate(keep);
    Ok(buf)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ObjectRef {
    /// Key relative to the configured prefix.
    pub key: String,
    /// SHA-256 of the uncompressed content.
    pub sha256: String,
    /// Uncompressed size.
    pub bytes: u64,
}

/// Uploaded last; its presence means the segment is complete.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Manifest {
    pub version: u32,
    pub sandbox: String,
    pub first_seq: u64,
    pub last_seq: u64,
    pub events: u64,
    pub prev: String,
    pub last_hash: String,
    /// False when the segment was already damaged on the host.
    pub chain_ok: bool,
    /// True when the exporter knew that earlier events were not archived.
    pub gap_before: bool,
    pub ocsf_version: String,
    pub labels: BTreeMap<String, String>,
    pub native: ObjectRef,
    pub ocsf: Vec<ObjectRef>,
}

pub struct Object {
    pub key: String,
    pub body: Vec<u8>,
}

/// Objects of one segment in upload order, without the manifest.
pub struct Bundle {
    pub objects: Vec<Object>,
    pub manifest: Manifest,
}

pub fn manifest_dir(sandbox: &str) -> String {
    format!("manifest/sandbox={}", key_part(sandbox))
}

/// Percent-encodes everything that could change the shape of a key.
pub fn key_part(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

pub fn stem(first_seq: u64, last_seq: u64, content_sha: &str) -> String {
    let id = content_sha.get(..16).unwrap_or(content_sha);
    format!("{first_seq:020}-{last_seq:020}-{id}")
}

pub fn compress(bytes: &[u8]) -> Result<Vec<u8>, ExportError> {
    zstd::bulk::compress(bytes, ZSTD_LEVEL).map_err(|e| ExportError::io("compress", e))
}

/// `None` when the content holds no readable event.
pub fn bundle(
    sandbox: &str,
    labels: &BTreeMap<String, String>,
    content: &[u8],
    gap_before: bool,
) -> Result<Option<Bundle>, ExportError> {
    let ctx = OcsfContext { sandbox, labels };
    let mut parts: BTreeMap<(u32, String), Vec<u8>> = BTreeMap::new();
    let chain = walk_chain(content, |ev, _| {
        let day = ev.ts.format("%Y-%m-%d").to_string();
        let out = parts.entry((class_uid(&ev.kind), day)).or_default();
        out.extend_from_slice(to_ocsf(ev, &ctx).to_string().as_bytes());
        out.push(b'\n');
    });
    let Some(chain) = chain else {
        return Ok(None);
    };
    let sha256 = sha_hex(content);
    let stem = stem(chain.first_seq, chain.last_seq, &sha256);
    let name = key_part(sandbox);
    let native = ObjectRef {
        key: format!("native/sandbox={name}/{stem}.jsonl.zst"),
        sha256,
        bytes: content.len() as u64,
    };
    let mut objects = vec![Object {
        key: native.key.clone(),
        body: compress(content)?,
    }];
    let mut ocsf = Vec::new();
    for ((class, day), body) in parts {
        let key = format!("ocsf/class={class}/date={day}/sandbox={name}/{stem}.jsonl.zst");
        ocsf.push(ObjectRef {
            key: key.clone(),
            sha256: sha_hex(&body),
            bytes: body.len() as u64,
        });
        objects.push(Object {
            key,
            body: compress(&body)?,
        });
    }
    Ok(Some(Bundle {
        objects,
        manifest: Manifest {
            version: MANIFEST_VERSION,
            sandbox: sandbox.to_owned(),
            first_seq: chain.first_seq,
            last_seq: chain.last_seq,
            events: chain.events,
            prev: chain.prev,
            last_hash: chain.last_hash,
            chain_ok: chain.ok,
            gap_before,
            ocsf_version: crate::OCSF_VERSION.to_owned(),
            labels: labels.clone(),
            native,
            ocsf,
        },
    }))
}

impl Manifest {
    pub fn key(&self) -> String {
        format!(
            "{}/{}.json",
            manifest_dir(&self.sandbox),
            stem(self.first_seq, self.last_seq, &self.native.sha256)
        )
    }
}
