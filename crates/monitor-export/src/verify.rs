//! Checks an archive using only what is in the bucket.

use crate::segment::{
    manifest_dir, stem, walk_chain, Chain, Manifest, ObjectRef, MANIFEST_VERSION,
};
use crate::store::Target;
use crate::{sha_hex, ExportError};
use futures::TryStreamExt;
use nanosb_monitor::GENESIS_PREV;
use object_store::ObjectStoreExt;
use std::collections::{HashMap, HashSet};
use std::io::Read;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ArchiveProblem {
    /// The manifest cannot be read, or does not describe its own key.
    BadManifest {
        key: String,
    },
    Missing {
        key: String,
    },
    /// The content does not match the hash in the manifest.
    Changed {
        key: String,
    },
    /// The chain inside the segment is broken.
    BrokenChain {
        key: String,
    },
    /// Earlier events are missing and the exporter did not know about it.
    MissingBefore {
        seq: u64,
    },
    /// The newest segment this host uploaded is not in the archive.
    MissingTail {
        seq: u64,
    },
}

impl std::fmt::Display for ArchiveProblem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::BadManifest { key } => write!(f, "invalid manifest: {key}"),
            Self::Missing { key } => write!(f, "missing object: {key}"),
            Self::Changed { key } => write!(f, "content was changed: {key}"),
            Self::BrokenChain { key } => write!(f, "broken hash chain inside: {key}"),
            Self::MissingBefore { seq } => write!(f, "events before seq {seq} are missing"),
            Self::MissingTail { seq } => {
                write!(
                    f,
                    "the newest uploaded segment (up to seq {seq}) is missing"
                )
            }
        }
    }
}

#[derive(Debug, Default)]
pub struct ArchiveReport {
    pub segments: u64,
    pub events: u64,
    /// Gaps the exporter recorded itself, e.g. retention deleted a segment
    /// before it was uploaded. First seq after each gap.
    pub known_gaps: Vec<u64>,
    pub problems: Vec<ArchiveProblem>,
}

struct Verified {
    chain: Chain,
    gap_before: bool,
    line_hashes: HashSet<String>,
}

/// `expected_head`: newest `(seq, hash)` the local cursor says was uploaded.
pub async fn verify_archive(
    target: &Target,
    sandbox: &str,
    expected_head: Option<(u64, &str)>,
) -> Result<ArchiveReport, ExportError> {
    let mut report = ArchiveReport::default();
    let mut good: Vec<Verified> = Vec::new();
    let dir = target.path(&manifest_dir(sandbox))?;
    let mut list = target.store.list(Some(&dir));
    let mut keys = Vec::new();
    while let Some(meta) = list.try_next().await? {
        keys.push(meta.location);
    }
    keys.sort();

    for key in keys {
        let name = key.to_string();
        let bytes = target.store.get(&key).await?.bytes().await?;
        let manifest = serde_json::from_slice::<Manifest>(&bytes)
            .ok()
            .filter(|m| m.version == MANIFEST_VERSION && m.sandbox == sandbox)
            // Its key repeats the seqs and content id, so a copy or a renamed
            // manifest cannot stand in for another segment.
            .filter(|m| target.path(&m.key()).is_ok_and(|k| k == key));
        let Some(m) = manifest else {
            report
                .problems
                .push(ArchiveProblem::BadManifest { key: name });
            continue;
        };
        for o in &m.ocsf {
            if let Err(p) = fetch(target, o).await? {
                report.problems.push(p);
            }
        }
        let content = match fetch(target, &m.native).await? {
            Ok(c) => c,
            Err(p) => {
                report.problems.push(p);
                continue;
            }
        };
        let mut line_hashes = HashSet::new();
        let chain = walk_chain(&content, |_, h| {
            line_hashes.insert(h.to_owned());
        });
        let Some(chain) = chain.filter(|c| describes(&m, c)) else {
            report
                .problems
                .push(ArchiveProblem::BadManifest { key: name });
            continue;
        };
        if !chain.ok {
            report.problems.push(ArchiveProblem::BrokenChain {
                key: m.native.key.clone(),
            });
        }
        report.segments += 1;
        good.push(Verified {
            chain,
            gap_before: m.gap_before,
            line_hashes,
        });
    }

    link(&good, &mut report);
    if let Some((seq, hash)) = expected_head {
        if !good.iter().any(|v| v.line_hashes.contains(hash)) {
            report.problems.push(ArchiveProblem::MissingTail { seq });
        }
    }
    Ok(report)
}

fn describes(m: &Manifest, c: &Chain) -> bool {
    (m.first_seq, m.last_seq, m.events) == (c.first_seq, c.last_seq, c.events)
        && m.prev == c.prev
        && m.last_hash == c.last_hash
        && m.native.key.ends_with(&format!(
            "/{}.jsonl.zst",
            stem(m.first_seq, m.last_seq, &m.native.sha256)
        ))
}

/// Every segment starts the log, continues another one, or has a known gap.
fn link(segments: &[Verified], report: &mut ArchiveReport) {
    let mut ends: HashMap<&str, usize> = HashMap::new();
    for (i, v) in segments.iter().enumerate() {
        ends.insert(&v.chain.last_hash, i);
    }
    for (i, v) in segments.iter().enumerate() {
        // An earlier upload of a file that kept growing is fully contained in
        // the later one: not a segment of its own.
        let contained = segments.iter().enumerate().any(|(j, w)| {
            i != j
                && w.chain.first_seq == v.chain.first_seq
                && w.chain.events > v.chain.events
                && v.line_hashes.is_subset(&w.line_hashes)
        });
        if contained {
            continue;
        }
        report.events += v.chain.events;
        let prev = v.chain.prev.as_str();
        if prev == GENESIS_PREV || ends.get(prev).is_some_and(|j| *j != i) {
            continue;
        }
        if v.gap_before {
            report.known_gaps.push(v.chain.first_seq);
        } else {
            report.problems.push(ArchiveProblem::MissingBefore {
                seq: v.chain.first_seq,
            });
        }
    }
}

/// Downloads an object and checks it. The outer error is a transport failure.
async fn fetch(
    target: &Target,
    o: &ObjectRef,
) -> Result<Result<Vec<u8>, ArchiveProblem>, ExportError> {
    let changed = || ArchiveProblem::Changed { key: o.key.clone() };
    let Ok(path) = target.path(&o.key) else {
        return Ok(Err(changed()));
    };
    let body = match target.store.get(&path).await {
        Ok(r) => r.bytes().await?,
        Err(object_store::Error::NotFound { .. }) => {
            return Ok(Err(ArchiveProblem::Missing { key: o.key.clone() }))
        }
        Err(e) => return Err(e.into()),
    };
    // Never unpack more than the manifest announces (decompression bomb).
    let mut out = Vec::new();
    let unpacked = zstd::stream::read::Decoder::new(&body[..])
        .and_then(|d| d.take(o.bytes.saturating_add(1)).read_to_end(&mut out));
    if unpacked.is_err() || out.len() as u64 != o.bytes || sha_hex(&out) != o.sha256 {
        return Ok(Err(changed()));
    }
    Ok(Ok(out))
}
