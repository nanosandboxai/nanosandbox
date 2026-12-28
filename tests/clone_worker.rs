//! Saving a clone in a process of its own (`sandbox::clone_worker`), with the
//! real program: what would hang or fill the one that opens it ends in time,
//! and the clone is kept with the reason.
#![cfg(unix)]

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use nanosb_host::gitcmd::{At, CloneGit, NO_SUBMODULES};
use sandbox::{BranchStrategy, ProjectMount};
use sha1_checked::Digest;

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@t"])
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {out:?}");
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

struct Case {
    _tmp: tempfile::TempDir,
    source: PathBuf,
    clone: PathBuf,
    mount: ProjectMount,
}

fn case() -> Case {
    sandbox::clone_worker::use_program(env!("CARGO_BIN_EXE_nanosb-runtime").into());
    let tmp = tempfile::tempdir().unwrap();
    let source = tmp.path().join("app");
    std::fs::create_dir(&source).unwrap();
    git(&source, &["init", "-q", "-b", "main"]);
    git(&source, &["commit", "-q", "--allow-empty", "-m", "init"]);
    let mut mount = ProjectMount::detect(&source).unwrap();
    let clones = tmp.path().join("clones");
    let clone = mount
        .setup_in(&clones, "worker01", &BranchStrategy::Auto)
        .unwrap();
    std::fs::write(clone.join("work"), "w").unwrap();
    Case {
        _tmp: tmp,
        source,
        clone,
        mount,
    }
}

impl Case {
    fn kept(&mut self, why: &str) {
        let t = Instant::now();
        let said = self.mount.teardown_with_notes().unwrap_err();
        assert!(said.contains(why), "{said}");
        assert!(self.clone.join("work").exists());
        let refs = git(&self.source, &["for-each-ref", "refs/nanosb-incoming"]);
        assert_eq!(refs, "");
        assert!(t.elapsed() < Duration::from_secs(90), "{:?}", t.elapsed());
    }
}

#[test]
fn it_saves() {
    let mut c = case();
    // Twice: a sync while it lives, then the save.
    git(&c.clone, &["add", "-A"]);
    git(&c.clone, &["commit", "-qm", "one"]);
    c.mount.create_source_branch_and_fetch().unwrap();
    std::fs::write(c.clone.join("late"), "l").unwrap();
    assert_eq!(c.mount.teardown_with_notes().unwrap(), Vec::<String>::new());
    let files = git(
        &c.source,
        &["ls-tree", "--name-only", "refs/nanosb/worker01"],
    );
    assert_eq!(files, "late\nwork");
    assert!(!c.clone.exists());
}

/// A pipe where git reads a file: whoever opens it waits for ever.
#[test]
fn a_pipe_ends_in_time() {
    let left = || {
        let all = std::fs::read_dir(std::env::temp_dir()).unwrap().flatten();
        all.filter(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            name.starts_with(&format!("nanosb-work-{}-", std::process::id()))
        })
        .map(|e| e.path())
        .collect::<std::collections::HashSet<_>>()
    };
    let before = left();
    for name in [".gitignore", ".gitattributes"] {
        let mut c = case();
        let pipe = c.clone.join(name);
        assert!(Command::new("mkfifo")
            .arg(&pipe)
            .status()
            .unwrap()
            .success());
        let own = CloneGit::open(&c.clone).unwrap();
        let t = Instant::now();
        let status = At::Clone(&own)
            .git()
            .args(["status", "--porcelain", NO_SUBMODULES])
            .output();
        assert!(t.elapsed() < Duration::from_secs(40));
        if let Err(e) = status {
            assert!(e.to_string().contains("never came"), "{e}");
        }
        c.kept("waited for something that never came");
    }
    // What the stopped ones had copied is gone, once the other tests' are too.
    let until = Instant::now() + Duration::from_secs(30);
    while !left().is_subset(&before) {
        assert!(Instant::now() < until, "{:?}", left());
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[test]
fn an_endless_file_is_not_read() {
    let mut c = case();
    let file = std::fs::File::create(c.clone.join("huge")).unwrap();
    file.set_len(1 << 40).unwrap();
    c.kept("huge is too large to commit (1024 GB)");
    // One that git refuses as well: an index, a pack.
    let mut c = case();
    let file = std::fs::File::create(c.clone.join(".git/index")).unwrap();
    file.set_len(1 << 40).unwrap();
    c.kept("larger than");
}

/// More than a worker may have of memory (4 GiB).
const GROWN: u64 = 6 << 30;

/// A file of [`GROWN`] zeros outside the clone.
fn zeros(c: &Case) -> String {
    let file = c._tmp.path().join("zeros");
    std::fs::File::create(&file)
        .unwrap()
        .set_len(GROWN)
        .unwrap();
    file.display().to_string()
}

/// Commit the object `id` as a file. The work tree has it empty, so only the
/// history holds it.
fn commit_grown(c: &Case, id: &str) {
    let line = format!("100644,{id},grown");
    git(&c.clone, &["update-index", "--add", "--cacheinfo", &line]);
    git(&c.clone, &["commit", "-qm", "grown"]);
    std::fs::write(c.clone.join("grown"), "").unwrap();
}

/// A loose object is copied piece by piece, whatever its size.
#[test]
#[ignore = "writes a 6 GB object; about a minute"]
fn a_large_object_is_saved_within_the_memory_limit() {
    let mut c = case();
    let file = zeros(&c);
    let id = git(
        &c.clone,
        &[
            "-c",
            "core.bigFileThreshold=1m",
            "hash-object",
            "-w",
            "--no-filters",
            &file,
        ],
    );
    commit_grown(&c, &id);
    assert_eq!(c.mount.teardown_with_notes().unwrap(), Vec::<String>::new());
    assert!(!c.clone.exists());
    let size = git(&c.source, &["cat-file", "-s", &id]);
    assert_eq!(size, GROWN.to_string());
}

/// A pack of a small blob of zeros and the blob `id`, [`GROWN`] zeros, as a
/// delta of it: copy the small one over and over. Its index is written here too,
/// as `git index-pack` would need the whole result in memory.
fn pack_a_grown_delta(c: &Case, id: &str) {
    const BLOB: u8 = 3;
    const OFS_DELTA: u8 = 6;
    const BASE: usize = 0x10000;
    let sha1 = |bytes: &[u8]| -> [u8; 20] {
        let mut hash = sha1_checked::Sha1::new();
        hash.update(bytes);
        hash.try_finalize().hash()[..].try_into().unwrap()
    };
    // An entry's head: its kind and size, 4 bits and then 7 a byte.
    let head = |kind: u8, mut size: usize| {
        let mut out = vec![kind << 4 | (size & 15) as u8];
        size >>= 4;
        while size > 0 {
            *out.last_mut().unwrap() |= 0x80;
            out.push((size & 127) as u8);
            size >>= 7;
        }
        out
    };
    // A size in a delta: 7 bits a byte, the lowest first.
    let varint = |mut n: u64| {
        let mut out = Vec::new();
        while n >= 128 {
            out.push(n as u8 | 0x80);
            n >>= 7;
        }
        out.push(n as u8);
        out
    };
    let deflate = |bytes: &[u8]| {
        let mut z = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::fast());
        z.write_all(bytes).unwrap();
        z.finish().unwrap()
    };
    let base = vec![0; BASE];
    // `0x80` alone: copy 0x10000 bytes from the start of the base.
    let mut delta = [varint(BASE as u64), varint(GROWN)].concat();
    delta.resize(delta.len() + (GROWN / BASE as u64) as usize, 0x80);

    let mut pack = b"PACK\0\0\0\x02\0\0\0\x02".to_vec();
    let base_at = pack.len();
    pack.extend([head(BLOB, BASE), deflate(&base)].concat());
    let delta_at = pack.len();
    // How far back the base is: 7 bits a byte, the highest first.
    let mut back = delta_at - base_at;
    let mut far = vec![(back & 127) as u8];
    while back >= 128 {
        back = (back >> 7) - 1;
        far.insert(0, 0x80 | (back & 127) as u8);
    }
    pack.extend([head(OFS_DELTA, delta.len()), far, deflate(&delta)].concat());
    let end = pack.len();
    let pack_sum = sha1(&pack);
    pack.extend(pack_sum);

    // The index, of version 2: how many ids start at most with each byte, the
    // ids, their entries' checksums and places, and two checksums.
    let base_id = sha1(&[format!("blob {BASE}\0").as_bytes(), &base].concat());
    let grown_id: [u8; 20] =
        std::array::from_fn(|i| u8::from_str_radix(&id[2 * i..2 * i + 2], 16).unwrap());
    let mut all = [(base_id, base_at, delta_at), (grown_id, delta_at, end)];
    all.sort();
    let mut idx = b"\xfftOc\0\0\0\x02".to_vec();
    for byte in 0..=255 {
        let n = all.iter().filter(|(id, ..)| id[0] <= byte).count() as u32;
        idx.extend(n.to_be_bytes());
    }
    for (id, ..) in all {
        idx.extend(id);
    }
    for (_, from, to) in all {
        let mut crc = flate2::Crc::new();
        crc.update(&pack[from..to]);
        idx.extend(crc.sum().to_be_bytes());
    }
    for (_, from, _) in all {
        idx.extend((from as u32).to_be_bytes());
    }
    idx.extend(pack_sum);
    let idx_sum = sha1(&idx);
    idx.extend(idx_sum);

    let to = c.clone.join(".git/objects/pack");
    std::fs::write(to.join("pack-grown.pack"), pack).unwrap();
    std::fs::write(to.join("pack-grown.idx"), idx).unwrap();
}

/// An object that is small in the clone and grows past all memory: a delta in a
/// pack, which can only be read whole, and libgit2 refuses one of this size.
/// (One that is not a delta is copied piece by piece, from a pack as well.)
#[test]
#[ignore = "packs a delta that grows to 6 GB; about a minute"]
fn a_packed_object_that_grows_is_stopped() {
    let mut c = case();
    let file = zeros(&c);
    let id = git(&c.clone, &["hash-object", "--no-filters", &file]);
    pack_a_grown_delta(&c, &id);
    assert_eq!(
        git(&c.clone, &["cat-file", "-s", &id]),
        GROWN.to_string(),
        "the pack does not hold it"
    );
    commit_grown(&c, &id);
    c.kept("overly large object");
}

/// A commit is read whole: one that is small in the clone and grows past all
/// memory meets the worker's limit.
#[test]
#[ignore = "writes a 6 GB commit (6 GB of disk for a while); about a minute"]
fn a_commit_that_grows_is_stopped() {
    let mut c = case();
    let head = git(&c.clone, &["rev-parse", "HEAD", "HEAD^{tree}"]);
    let (parent, tree) = head.split_once('\n').unwrap();
    let file = c._tmp.path().join("commit");
    let who = "t <t@t> 0 +0000";
    let mut commit = std::fs::File::create(&file).unwrap();
    write!(
        commit,
        "tree {tree}\nparent {parent}\nauthor {who}\ncommitter {who}\n\n"
    )
    .unwrap();
    // A long message (git takes no NUL bytes in one).
    let piece = vec![b'x'; 1 << 20];
    for _ in 0..GROWN >> 20 {
        commit.write_all(&piece).unwrap();
    }
    let path = file.display().to_string();
    let id = git(
        &c.clone,
        &[
            "-c",
            "core.bigFileThreshold=1m",
            "hash-object",
            "-w",
            "-t",
            "commit",
            "--no-filters",
            &path,
        ],
    );
    // (`git update-ref` would read it.)
    let branch = git(&c.clone, &["symbolic-ref", "HEAD"]);
    std::fs::write(c.clone.join(".git").join(branch), id + "\n").unwrap();
    c.kept("it needed too much memory");
}

/// A folder that an earlier sandbox had is looked at before the next one gets it:
/// what never answers there does not hold that one up.
#[test]
fn a_folder_that_never_answers_is_given_up() {
    let c = case();
    let config = c.source.join(".git/config");
    std::fs::remove_file(&config).unwrap();
    let made = Command::new("mkfifo").arg(&config).status().unwrap();
    assert!(made.success());
    let t = Instant::now();
    let why = sandbox::folder_repo::Start::of(&c.source, &c.source).unwrap_err();
    let ended = ["waited for something", "took too long"];
    assert!(ended.iter().any(|e| why.contains(e)), "{why}");
    assert!(t.elapsed() < Duration::from_secs(75), "{:?}", t.elapsed());
}

/// A save that takes long ends when the user keeps the clone: nothing is lost,
/// and the next one goes through.
#[test]
fn a_save_ends_on_request() {
    let mut c = case();
    // A pipe: it waits, for long enough to be asked.
    let pipe = c.clone.join(".gitignore");
    let made = Command::new("mkfifo").arg(&pipe).status().unwrap();
    assert!(made.success());
    assert!(!sandbox::clone_worker::stop_saving(&c.clone));
    let clone = c.clone.clone();
    let t = Instant::now();
    let asker = std::thread::spawn(move || {
        while !sandbox::clone_worker::stop_saving(&clone) {
            std::thread::sleep(Duration::from_millis(20));
        }
    });
    let said = c.mount.teardown_with_notes().unwrap_err();
    asker.join().unwrap();
    assert!(said.contains("stopped on request"), "{said}");
    assert!(t.elapsed() < Duration::from_secs(15), "{:?}", t.elapsed());
    std::fs::remove_file(pipe).unwrap();
    c.mount.teardown_with_notes().unwrap();
    assert!(!c.clone.exists());
}
