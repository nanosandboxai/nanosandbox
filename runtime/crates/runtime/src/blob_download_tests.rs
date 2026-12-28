//! Against a registry of our own on this computer: what a real one does when
//! its connection breaks or a server of it has trouble.
use super::*;
use crate::auth::CredentialStore;
use crate::config::{PullPolicy, RegistryConfig};
use crate::image::LayerProgress;
use sha2::{Digest, Sha256};
use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

const SIZE: usize = 2 << 20;

/// What the registry does with the requests for one blob.
#[derive(Clone, Copy, PartialEq, Debug)]
enum How {
    /// The first time: half of it, then nothing any more.
    SilentOnce,
    /// The same, every time.
    Silent,
    /// The first time: half of it, then the end.
    BreaksOnce,
    /// Not even an answer.
    Mute,
    /// 256 KB more each time, then the end.
    Drops,
    /// An answer that stays the same.
    Status(u16),
    /// 404 with the registry's own word for it, every time.
    Unknown,
    /// The first time: this answer.
    StatusOnce(u16),
    /// This answer so many times, with these words.
    Says(u16, usize, &'static str),
    /// It sends each request to an address of its own, and the first of them answers
    /// this.
    ElsewhereOnce(u16),
    /// Whole, and not what was asked for.
    Wrong,
    /// Its first half is not that of the rest.
    WrongHalf,
    /// The manifest, not the blob: this status so many times, with these words. (0: half
    /// an answer.)
    Manifest(u16, usize, &'static str),
    /// It has a token server, and gives nothing without a token unless it is `true`. So
    /// many times that it is asked for a token: this. (0: no answer.)
    Token(u16, usize, &'static str, bool),
}

struct Registry {
    host: String,
    asked: Arc<AtomicUsize>,
    /// How often a password came.
    passwords: Arc<AtomicUsize>,
    /// Pull from it with one.
    password: bool,
    /// It takes requests and says nothing, whatever it is.
    gone: Arc<AtomicBool>,
    /// Its image is another one now, whose layer does not come.
    newer: Arc<AtomicBool>,
}

fn sha(bytes: &[u8]) -> String {
    let hex = Sha256::digest(bytes);
    let hex: String = hex.iter().map(|b| format!("{b:02x}")).collect();
    format!("sha256:{hex}")
}

fn layer() -> Vec<u8> {
    (0..SIZE).map(|i| (i * 31 / 7) as u8).collect()
}

/// A registry with one image: the layer comes as `how` says, in parts if
/// `parts`.
fn registry(how: How, parts: bool, config_too: bool) -> Registry {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let host = listener.local_addr().unwrap().to_string();
    let asked = Arc::new(AtomicUsize::new(0));
    let passwords = Arc::new(AtomicUsize::new(0));
    let (count, seen) = (asked.clone(), passwords.clone());
    let gone = Arc::new(AtomicBool::new(false));
    let newer = Arc::new(AtomicBool::new(false));
    let (away, changed) = (gone.clone(), newer.clone());
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let (count, seen) = (count.clone(), seen.clone());
            let (away, changed) = (away.clone(), changed.clone());
            std::thread::spawn(move || {
                serve(
                    stream,
                    how,
                    parts,
                    config_too,
                    &count,
                    &seen,
                    (&away, &changed),
                );
            });
        }
    });
    Registry {
        host,
        asked,
        passwords,
        password: false,
        gone,
        newer,
    }
}

fn serve(
    stream: TcpStream,
    how: How,
    parts: bool,
    config_too: bool,
    asked: &AtomicUsize,
    passwords: &AtomicUsize,
    (gone, newer): (&AtomicBool, &AtomicBool),
) {
    let mut from = BufReader::new(stream.try_clone().unwrap());
    let mut to = stream;
    let (blob, config) = (layer(), b"{}".to_vec());
    loop {
        let mut request = String::new();
        if from.read_line(&mut request).unwrap_or(0) == 0 {
            return;
        }
        let mut range = None;
        let mut token = false;
        loop {
            let mut line = String::new();
            from.read_line(&mut line).unwrap();
            if line.trim().is_empty() {
                break;
            }
            let line = line.to_lowercase();
            token |= line.trim() == "authorization: bearer t0";
            if line.starts_with("authorization: basic ") {
                passwords.fetch_add(1, Ordering::SeqCst);
            }
            if let Some(r) = line.trim().strip_prefix("range: bytes=") {
                range = r.trim_end_matches('-').parse::<usize>().ok();
            }
        }
        let mut answer = |status: &str, more: &str, body: &[u8], len: usize| {
            let head = format!("HTTP/1.1 {status}\r\nContent-Length: {len}\r\n{more}\r\n");
            to.write_all(head.as_bytes())
                .and_then(|()| to.write_all(body))
                .and_then(|()| to.flush())
        };
        if gone.load(Ordering::SeqCst) {
            asked.fetch_add(1, Ordering::SeqCst);
            std::thread::sleep(Duration::from_secs(60));
            return;
        }
        let path = request.split(' ').nth(1).unwrap_or("").to_string();
        if let Some(nth) = path.strip_prefix("/downloads/") {
            match how {
                How::ElsewhereOnce(code) if nth == "0" => {
                    answer(&format!("{code} No"), "", b"", 0).ok()
                }
                _ => answer("200 OK", "", &blob, blob.len()).ok(),
            };
            continue;
        }
        let descriptor = |bytes: &[u8], kind: &str| {
            let (digest, size) = (sha(bytes), bytes.len());
            format!(r#"{{"mediaType":"{kind}","digest":"{digest}","size":{size}}}"#)
        };
        if let How::Token(code, times, says, open) = how {
            if path.starts_with("/token") {
                match asked.fetch_add(1, Ordering::SeqCst) {
                    n if n < times && code == 0 => return,
                    n if n < times => {
                        answer(&format!("{code} No"), "", says.as_bytes(), says.len())
                    }
                    _ => answer("200 OK", "", br#"{"token":"t0"}"#, 14),
                }
                .ok();
                continue;
            }
            if !token && (!open || path == "/v2/") {
                let here = from.get_ref().local_addr().unwrap();
                let where_ = format!("Bearer realm=\"http://{here}/token\",service=\"s\"");
                let more = format!("WWW-Authenticate: {where_}\r\n");
                answer("401 No", &more, b"", 0).ok();
                continue;
            }
        }
        if let (true, How::Manifest(code, times, says)) = (path.contains("/manifests/"), how) {
            if asked.fetch_add(1, Ordering::SeqCst) < times {
                if code == 0 {
                    answer("200 OK", "", b"{", 100).ok();
                    return;
                }
                answer(&format!("{code} No"), "", says.as_bytes(), says.len()).ok();
                continue;
            }
        }
        if path.contains("/manifests/") {
            let kind = "application/vnd.oci.image.manifest.v1+json";
            let manifest = format!(
                r#"{{"schemaVersion":2,"mediaType":"{kind}","config":{},"layers":[{}]}}"#,
                descriptor(&config, "application/vnd.oci.image.config.v1+json"),
                match newer.load(Ordering::SeqCst) {
                    true => descriptor(b"newer", "application/vnd.oci.image.layer.v1.tar"),
                    false => descriptor(&blob, "application/vnd.oci.image.layer.v1.tar"),
                },
            );
            let more = format!(
                "Content-Type: {kind}\r\nDocker-Content-Digest: {}\r\n",
                sha(manifest.as_bytes())
            );
            answer("200 OK", &more, manifest.as_bytes(), manifest.len()).ok();
            continue;
        }
        let is_config = path.ends_with(&sha(&config));
        if !path.contains("/blobs/") || (is_config && !config_too) {
            let body: &[u8] = if is_config { &config } else { b"" };
            answer("200 OK", "", body, body.len()).ok();
            continue;
        }
        let whole = if is_config {
            config.clone()
        } else {
            blob.clone()
        };
        let nth = asked.fetch_add(1, Ordering::SeqCst);
        let start = range.filter(|_| parts).unwrap_or(0);
        let (status, more) = match start {
            0 => ("200 OK", String::new()),
            n => (
                "206 Partial Content",
                format!(
                    "Content-Range: bytes {n}-{}/{}\r\n",
                    whole.len() - 1,
                    whole.len()
                ),
            ),
        };
        let mut rest = whole[start..].to_vec();
        let half = whole.len() / 2;
        let silence = || std::thread::sleep(Duration::from_secs(20));
        match how {
            How::Silent | How::SilentOnce | How::BreaksOnce | How::WrongHalf
                if nth == 0 || how == How::Silent =>
            {
                let part = half.saturating_sub(start);
                if how == How::WrongHalf {
                    rest[0] ^= 1;
                }
                answer(status, &more, &rest[..part], rest.len()).ok();
                if matches!(how, How::Silent | How::SilentOnce) {
                    silence();
                }
                return;
            }
            How::Drops => {
                let part = rest.len().min(256 << 10);
                answer(status, &more, &rest[..part], rest.len()).ok();
                return;
            }
            How::Mute => {
                silence();
                return;
            }
            How::Status(code) => {
                answer(&format!("{code} No"), "", b"{}", 2).ok();
            }
            How::Says(code, times, says) if nth < times => {
                answer(&format!("{code} No"), "", says.as_bytes(), says.len()).ok();
            }
            How::StatusOnce(code) if nth == 0 => {
                answer(&format!("{code} No"), "", b"{}", 2).ok();
            }
            How::Unknown => {
                let said = br#"{"errors":[{"code":"BLOB_UNKNOWN","message":"not here"}]}"#;
                answer("404 No", "", said, said.len()).ok();
            }
            How::ElsewhereOnce(_) => {
                let to = format!("Location: /downloads/{nth}\r\n");
                answer("307 Elsewhere", &to, b"", 0).ok();
            }
            How::Wrong => {
                rest[0] ^= 1;
                answer(status, &more, &rest, rest.len()).ok();
            }
            _ => {
                answer(status, &more, &rest, rest.len()).ok();
            }
        }
    }
}

type Seen = Vec<(u64, u64, bool)>;

/// How long a client waits for a registry that says nothing. One that answers
/// has much longer, so that a busy computer is no silence.
const SILENCE: Duration = Duration::from_secs(2);

fn manager(r: &Registry, home: &Path, silent: bool) -> ImageManager {
    let mut credentials = CredentialStore::empty();
    if r.password {
        credentials.add_credentials(&r.host, "u".into(), "p".into());
    }
    manager_with(r, home, silent, credentials)
}

fn manager_with(
    r: &Registry,
    home: &Path,
    silent: bool,
    credentials: CredentialStore,
) -> ImageManager {
    READ_IN_TESTS.set(silent.then_some(SILENCE));
    let manager = ImageManager::with_options(
        home.to_path_buf(),
        Some(credentials),
        vec![RegistryConfig {
            host: r.host.clone(),
            insecure: true,
            skip_tls_verify: false,
        }],
    );
    READ_IN_TESTS.set(None);
    manager.unwrap()
}

/// Pull the image from `r`, which goes silent if `silent`; the answer, the layer's reports, and what is in the cache.
async fn pull(r: &Registry, home: &Path, silent: bool) -> (Result<(), String>, Seen) {
    let manager = manager(r, home, silent);
    let seen: Arc<Mutex<Seen>> = Arc::default();
    let to = seen.clone();
    let on: PullProgressFn = Arc::new(move |p: LayerProgress| {
        to.lock().unwrap().push((p.current, p.total, p.done));
    });
    let image = format!("{}/test/image:v1", r.host);
    let done = manager
        .pull_with_progress(&image, Some(on))
        .await
        .map(|_| ())
        .map_err(|e| e.to_string());
    let seen = seen.lock().unwrap().clone();
    let forward = seen.windows(2).all(|w| w[0].0 <= w[1].0);
    let within = seen.iter().all(|s| s.0 <= s.1 && s.1 == SIZE as u64);
    assert!(forward && within, "{seen:?}");
    (done, seen)
}

fn blobs(home: &Path) -> Vec<String> {
    let all = std::fs::read_dir(home.join("blobs/sha256")).unwrap();
    let mut all: Vec<_> = all
        .map(|e| format!("sha256:{}", e.unwrap().file_name().to_string_lossy()))
        .collect();
    all.sort();
    all
}

#[tokio::test]
async fn a_layer_that_breaks_off_is_gone_on_with() {
    let cases = [
        (How::SilentOnce, true, 2),
        (How::SilentOnce, false, 2),
        (How::BreaksOnce, true, 2),
        (How::BreaksOnce, false, 2),
        // More breaks than tries, each with something new.
        (How::Drops, true, 8),
        // Its first half was wrong: once more, whole.
        (How::WrongHalf, true, 3),
    ];
    // At the same time: the silent ones wait.
    let all = cases.map(|(how, parts, asked)| async move {
        let home = tempfile::tempdir().unwrap();
        let r = registry(how, parts, false);
        let silent = how == How::SilentOnce;
        let (done, seen) = pull(&r, home.path(), silent).await;
        assert_eq!(done, Ok(()), "{how:?} {parts}");
        assert_eq!(seen.last(), Some(&(SIZE as u64, SIZE as u64, true)));
        let n = r.asked.load(Ordering::SeqCst);
        // (A computer that is very busy may be silent once more.)
        let enough = n == asked || (silent && n > asked);
        assert!(enough, "{how:?} {parts}: {n}");
        let mut both = vec![sha(b"{}"), sha(&layer())];
        both.sort();
        assert_eq!(blobs(home.path()), both);
    });
    futures_util::future::join_all(all).await;
}

#[tokio::test]
async fn a_download_that_stays_silent_says_so() {
    let cases = [(How::Silent, true), (How::Silent, false), (How::Mute, true)];
    let all = cases.map(|(how, parts)| async move {
        let home = tempfile::tempdir().unwrap();
        let r = registry(how, parts, false);
        let (done, _) = pull(&r, home.path(), true).await;
        let why = done.unwrap_err();
        assert!(
            why.contains("the download stalled: it went silent"),
            "{why}"
        );
        assert!(
            why.contains("goes on with the parts that are here"),
            "{why}"
        );
        assert_eq!(blobs(home.path()), Vec::<String>::new(), "no half ones");
        // The registry is back: the pull goes through.
        let well = registry(How::BreaksOnce, true, false);
        assert_eq!(pull(&well, home.path(), false).await.0, Ok(()));
    });
    // An end at all is what this is about: without a limit there is none.
    futures_util::future::join_all(all).await;
}

#[tokio::test]
async fn an_answer_that_stays_the_same_is_asked_for_once() {
    for how in [
        How::Status(401),
        How::Status(403),
        How::Says(429, usize::MAX, LIMIT),
        How::Wrong,
    ] {
        let home = tempfile::tempdir().unwrap();
        let r = registry(how, true, false);
        let (done, _) = pull(&r, home.path(), false).await;
        let why = done.unwrap_err();
        assert!(!why.contains("stalled"), "{how:?}: {why}");
        assert_eq!(r.asked.load(Ordering::SeqCst), 1, "{how:?}: {why}");
        assert_eq!(blobs(home.path()), Vec::<String>::new());
    }
}

/// The registry is asked again, and not the address it sent the first request to.
#[tokio::test]
async fn a_server_that_has_trouble_once_costs_no_image() {
    for how in [
        How::ElsewhereOnce(404),
        How::ElsewhereOnce(503),
        How::StatusOnce(404),
        How::StatusOnce(500),
    ] {
        let home = tempfile::tempdir().unwrap();
        let r = registry(how, true, false);
        assert_eq!(pull(&r, home.path(), false).await.0, Ok(()), "{how:?}");
        assert_eq!(r.asked.load(Ordering::SeqCst), 2, "{how:?}");
    }
}

#[tokio::test]
async fn a_layer_that_stays_away_is_asked_for_three_times() {
    for (how, says) in [(How::Status(404), "404"), (How::Unknown, "not here")] {
        let home = tempfile::tempdir().unwrap();
        let r = registry(how, true, false);
        let why = pull(&r, home.path(), false).await.0.unwrap_err();
        assert!(why.contains(says), "{how:?}: {why}");
        assert_eq!(r.asked.load(Ordering::SeqCst), 3, "{how:?}: {why}");
        assert_eq!(blobs(home.path()), Vec::<String>::new());
    }
}

const LIMIT: &str = r#"{"errors":[{"code":"TOOMANYREQUESTS","message":"You have reached your unauthenticated pull rate limit."}]}"#;

#[tokio::test]
async fn a_manifest_is_asked_for_again_only_when_that_may_help() {
    const GONE: &str = r#"{"errors":[{"code":"MANIFEST_UNKNOWN","message":"no such tag"}]}"#;
    let always = usize::MAX;
    for (how, asked, says) in [
        // Half an answer, and the server's own trouble. (The fourth is the layer.)
        (How::Manifest(0, 2, ""), 4, None),
        (How::Manifest(503, 2, "busy"), 4, None),
        (How::Manifest(502, always, "busy"), 3, Some("busy")),
        (How::Manifest(404, always, GONE), 1, Some("no such tag")),
        (How::Manifest(404, always, "gone"), 1, Some("gone")),
        (How::Manifest(401, always, ""), 1, Some("Not authorized")),
        (
            How::Manifest(403, always, "not yours"),
            1,
            Some("not yours"),
        ),
        (How::Manifest(429, always, LIMIT), 1, Some("rate limit")),
    ] {
        let home = tempfile::tempdir().unwrap();
        let r = registry(how, true, false);
        let done = pull(&r, home.path(), false).await.0;
        match says {
            None => assert_eq!(done, Ok(()), "{how:?}"),
            Some(says) => {
                let why = done.unwrap_err();
                assert!(why.contains(says), "{how:?}: {why}");
            }
        }
        assert_eq!(r.asked.load(Ordering::SeqCst), asked, "{how:?}");
    }
}

/// Of the manifest and of a layer alike.
#[tokio::test]
async fn a_pull_limit_says_what_helps() {
    for how in [How::Manifest(429, 1, LIMIT), How::Says(429, 1, LIMIT)] {
        let home = tempfile::tempdir().unwrap();
        let r = registry(how, true, false);
        let why = pull(&r, home.path(), false).await.0.unwrap_err();
        for part in ["for each address", "in a certain time", "docker login"] {
            assert!(why.contains(part), "{how:?}, no {part:?}: {why}");
        }
    }
}

/// As Amazon's public registry says it: so many in a second.
const RATE: &str = r#"{"errors":[{"code":"TOOMANYREQUESTS","message":"Rate exceeded"}]}"#;

#[tokio::test]
async fn too_many_requests_are_waited_for() {
    let always = usize::MAX;
    for (how, asked, done) in [
        // (The fourth is the layer.)
        (How::Manifest(429, 2, RATE), 4, true),
        (How::Manifest(429, 2, "slow down"), 4, true),
        (How::Manifest(429, always, RATE), 3, false),
        (How::Says(429, 2, RATE), 3, true),
        (How::Says(429, always, RATE), 3, false),
        (How::Token(429, 2, RATE, false), 4, true),
    ] {
        let home = tempfile::tempdir().unwrap();
        let r = registry(how, true, false);
        let start = std::time::Instant::now();
        let got = pull(&r, home.path(), false).await.0;
        assert_eq!(got.is_ok(), done, "{how:?}: {got:?}");
        assert_eq!(r.asked.load(Ordering::SeqCst), asked, "{how:?}");
        assert!(
            start.elapsed() >= BUSY * 3,
            "{how:?}: one pause, and a longer one"
        );
        if let Err(why) = got {
            assert!(why.contains("Rate exceeded"), "{why}");
            assert!(why.contains("try again in a minute"), "{why}");
            assert!(!why.contains("docker login"), "{why}");
        }
    }
}

/// The registry only says 401 then: `oci-client` asks it without a token.
#[tokio::test]
async fn a_token_that_does_not_come_is_asked_for_again() {
    // (The body says nothing about the kind of a failure.)
    for (code, says) in [
        (503, "<html>busy</html>"),
        (
            503,
            r#"{"errors":[{"code":"UNAVAILABLE","message":"busy"}]}"#,
        ),
        (401, "denied"),
    ] {
        let home = tempfile::tempdir().unwrap();
        let r = registry(How::Token(code, 2, says, false), true, false);
        assert_eq!(
            pull(&r, home.path(), false).await.0,
            Ok(()),
            "{code} {says}"
        );
        let asked = r.asked.load(Ordering::SeqCst);
        assert_eq!(asked, 4, "three for it, and the layer");
    }
    // An image that needs none comes without, whatever the token server does.
    for code in [503, 401, 0] {
        let home = tempfile::tempdir().unwrap();
        let r = registry(How::Token(code, usize::MAX, "{}", true), true, false);
        assert_eq!(pull(&r, home.path(), false).await.0, Ok(()), "{code}");
    }
}

/// A registry that is out of reach is waited for three times, and not once more for the
/// token and for the manifest.
#[tokio::test]
async fn a_registry_that_says_nothing_is_asked_three_times() {
    let home = tempfile::tempdir().unwrap();
    let r = registry(How::Status(200), true, false);
    r.gone.store(true, Ordering::SeqCst);
    let why = pull(&r, home.path(), true).await.0.unwrap_err();
    assert!(why.contains("it went silent (tried 3 times)"), "{why}");
    assert_eq!(r.asked.load(Ordering::SeqCst), 3);
}

/// The record of the one image here.
fn record(home: &Path) -> std::path::PathBuf {
    let mut at = home.join("manifests");
    while at.is_dir() {
        at = std::fs::read_dir(&at)
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
    }
    at
}

/// As if the registry had confirmed what is here long ago, and not a moment.
fn long_ago(home: &Path) {
    confirmed(home, std::time::UNIX_EPOCH);
}

fn confirmed(home: &Path, at: std::time::SystemTime) {
    let file = std::fs::File::options().write(true).open(record(home));
    file.unwrap().set_modified(at).unwrap();
}

/// A start waits a few seconds for a registry when the image is here already.
#[tokio::test]
async fn a_start_does_not_wait_long_for_what_is_here() {
    let home = tempfile::tempdir().unwrap();
    let r = registry(How::BreaksOnce, true, false);
    assert_eq!(pull(&r, home.path(), false).await.0, Ok(()));
    let image = format!("{}/test/image:v1", r.host);
    long_ago(home.path());
    r.gone.store(true, Ordering::SeqCst);
    r.asked.store(0, Ordering::SeqCst);
    let manager = manager(&r, home.path(), true);
    let start = std::time::Instant::now();
    manager
        .pull_for_start(&image, PullPolicy::Always)
        .await
        .unwrap();
    assert!(start.elapsed() < SILENCE, "{:?}", start.elapsed());
    assert_eq!(r.asked.load(Ordering::SeqCst), 1);
    // It stays with the older one, and says so.
    let notice = manager.older_notice().unwrap();
    for part in [
        "no answer within 1 s",
        "nanosb pull",
        &image,
        "last confirmed on 1970-01-01",
    ] {
        assert!(notice.contains(part), "no {part:?} in: {notice}");
    }
    // Who asks for a pull by name has the three tries.
    r.asked.store(0, Ordering::SeqCst);
    manager.pull(&image).await.unwrap();
    assert_eq!(r.asked.load(Ordering::SeqCst), 3);
    // An image that is not whole here has them too.
    let layer = sha(&layer());
    let layer = layer.strip_prefix("sha256:").unwrap();
    std::fs::remove_file(home.path().join("blobs/sha256").join(layer)).unwrap();
    r.asked.store(0, Ordering::SeqCst);
    manager
        .pull_for_start(&image, PullPolicy::Always)
        .await
        .unwrap_err();
    assert_eq!(r.asked.load(Ordering::SeqCst), 3);
}

/// What the names of the policies promise, whatever the registry does.
#[tokio::test]
async fn missing_and_never_do_not_ask_for_what_is_here() {
    let home = tempfile::tempdir().unwrap();
    let r = registry(How::BreaksOnce, true, false);
    let image = format!("{}/test/image:v1", r.host);
    let blob = |bytes: &[u8]| {
        let digest = sha(bytes);
        let name = digest.strip_prefix("sha256:").unwrap();
        home.path().join("blobs/sha256").join(name)
    };
    let manager = manager(&r, home.path(), true);
    let ask = |policy| manager.pull_for_start(&image, policy);
    let asked = || r.asked.swap(0, Ordering::SeqCst);
    let refused = |e: crate::Error| {
        let why = e.to_string();
        let how = format!("nanosb pull {image}");
        assert!(why.contains("'never'") && why.contains(&how), "{why}");
    };

    r.gone.store(true, Ordering::SeqCst);
    refused(ask(PullPolicy::Never).await.unwrap_err());
    assert_eq!(asked(), 0);
    r.gone.store(false, Ordering::SeqCst);
    ask(PullPolicy::Missing).await.unwrap();
    long_ago(home.path());
    r.gone.store(true, Ordering::SeqCst);
    asked();
    ask(PullPolicy::Missing).await.unwrap();
    ask(PullPolicy::Never).await.unwrap();
    assert_eq!(asked(), 0, "however old");

    // Not whole: without its layer, and without its config.
    for part in [layer(), b"{}".to_vec()] {
        std::fs::remove_file(blob(&part)).unwrap();
        asked();
        r.gone.store(true, Ordering::SeqCst);
        refused(ask(PullPolicy::Never).await.unwrap_err());
        assert_eq!(asked(), 0);
        r.gone.store(false, Ordering::SeqCst);
        ask(PullPolicy::Missing).await.unwrap();
        assert!(blob(&part).exists());
    }
    // A record of v0.3.0 does not name the config, which has the PATH.
    let record = record(home.path());
    let text = std::fs::read_to_string(&record).unwrap();
    let mut info: serde_json::Value = serde_json::from_str(&text).unwrap();
    info.as_object_mut().unwrap().remove("image_config_digest");
    std::fs::write(&record, info.to_string()).unwrap();
    ask(PullPolicy::Never).await.unwrap();
    ask(PullPolicy::Missing).await.unwrap();
    let text = std::fs::read_to_string(&record).unwrap();
    assert!(text.contains("image_config_digest"), "{text}");
}

/// Docker's helper may ask the user for a password: its time is not the registry's.
#[cfg(unix)]
#[tokio::test]
async fn a_slow_sign_in_does_not_keep_the_older_image() {
    use std::os::unix::fs::PermissionsExt;
    let home = tempfile::tempdir().unwrap();
    let r = registry(How::BreaksOnce, true, false);
    let image = format!("{}/test/image:v1", r.host);
    manager(&r, home.path(), false).pull(&image).await.unwrap();
    long_ago(home.path());

    let script = home.path().join("docker-credential-slow");
    let wait = ASK.as_secs_f32() * 1.5;
    std::fs::write(&script, format!("#!/bin/sh\nsleep {wait}\nexit 1\n")).unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    let helper = CredentialStore::asking(home.path(), "slow");
    let manager = manager_with(&r, home.path(), false, helper);
    manager
        .pull_for_start(&image, PullPolicy::Always)
        .await
        .unwrap();
    assert_eq!(manager.older_notice(), None);
    let age = std::fs::metadata(record(home.path())).unwrap().modified();
    assert!(
        age.unwrap().elapsed().unwrap() < Duration::from_secs(60),
        "asked"
    );
}

/// The config has the image's PATH.
#[tokio::test]
async fn an_image_without_its_config_is_not_whole() {
    let home = tempfile::tempdir().unwrap();
    let r = registry(How::BreaksOnce, true, false);
    let image = format!("{}/test/image:v1", r.host);
    let manager = manager(&r, home.path(), true);
    manager.pull(&image).await.unwrap();
    let config = sha(b"{}");
    let config = config.strip_prefix("sha256:").unwrap();
    std::fs::remove_file(home.path().join("blobs/sha256").join(config)).unwrap();
    long_ago(home.path());
    r.gone.store(true, Ordering::SeqCst);
    r.asked.store(0, Ordering::SeqCst);
    let start = manager.pull_for_start(&image, PullPolicy::Always).await;
    start.unwrap_err();
    assert_eq!(r.asked.load(Ordering::SeqCst), 3);
    manager.pull(&image).await.unwrap_err();
}

/// `nanosb cache prune --all` and a start at the same time.
#[tokio::test]
async fn a_start_looks_at_the_cache_when_no_removal_runs() {
    for policy in [PullPolicy::Always, PullPolicy::Missing, PullPolicy::Never] {
        let home = tempfile::tempdir().unwrap();
        let r = registry(How::BreaksOnce, true, false);
        let image = format!("{}/test/image:v1", r.host);
        let manager = Arc::new(manager(&r, home.path(), false));
        manager.pull(&image).await.unwrap();
        let removal = manager.try_lock_cache_exclusive(Duration::ZERO).unwrap();
        let (m, i) = (manager.clone(), image.clone());
        let start = tokio::spawn(async move { m.pull_for_start(&i, policy).await });
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert!(!start.is_finished(), "{policy:?} did not wait");
        std::fs::remove_dir_all(home.path().join("blobs")).unwrap();
        drop(removal);
        match (policy, start.await.unwrap()) {
            (PullPolicy::Never, Err(e)) => assert!(e.to_string().contains("not whole"), "{e}"),
            (PullPolicy::Never, Ok(_)) => panic!("a removed image was used"),
            (_, got) => {
                let layers = got.unwrap().layers;
                assert!(layers.iter().all(|l| manager.layer_exists(l)), "{policy:?}");
            }
        }
        // And a removal waits for a start that uses the image.
        let used = manager.lock_cache_shared().unwrap();
        let busy = manager.prune(true).unwrap_err().to_string();
        assert!(busy.contains("busy"), "{busy}");
        drop(used);
        manager.prune(true).unwrap();
    }
}

/// Somebody offline knows it: once a day is enough. A registry that is there and says no
/// is told at every start.
#[tokio::test]
async fn nobody_there_is_told_once_the_image_is_a_day_old() {
    let hours = |n: u64| std::time::SystemTime::now() - Duration::from_secs(n * 3600);
    let free = TcpListener::bind("127.0.0.1:0").unwrap();
    let nobody = free.local_addr().unwrap().to_string();
    drop(free);
    // (Of the documentation's network: nothing answers, or the network is not reached.)
    let nowhere = "192.0.2.1:81".to_string();
    for (what, at, age, told) in [
        // Windows takes about two seconds to say so, for each address of a name: the
        // limit is over before.
        ("refused", Some(&nobody), 2, false),
        ("refused", Some(&nobody), 23, false),
        ("refused", Some(&nobody), 25, true),
        ("no answer to a connect", Some(&nowhere), 2, false),
        ("no answer to a connect", Some(&nowhere), 25, true),
        ("says no", None, 2, true),
        ("takes the connection and is silent", None, 2, true),
    ] {
        let home = tempfile::tempdir().unwrap();
        let r = registry(How::BreaksOnce, true, false);
        let image = format!("{}/test/image:v1", r.host);
        manager(&r, home.path(), false).pull(&image).await.unwrap();
        // The same image, of another registry.
        let mut other = registry(How::Manifest(403, usize::MAX, "no"), true, false);
        if let Some(at) = at {
            other.host = at.clone();
        }
        if what.ends_with("silent") {
            other.gone.store(true, Ordering::SeqCst);
        }
        let dir = |host: &str| match cfg!(windows) {
            true => home.path().join("manifests").join(host.replace(':', "_")),
            false => home.path().join("manifests").join(host),
        };
        std::fs::rename(dir(&r.host), dir(&other.host)).unwrap();
        confirmed(home.path(), hours(age));

        let manager = manager(&other, home.path(), false);
        let image = format!("{}/test/image:v1", other.host);
        let start = manager.pull_for_start(&image, PullPolicy::Always).await;
        start.unwrap();
        let notice = manager.older_notice();
        assert_eq!(notice.is_some(), told, "{what}, {age} h: {notice:?}");
    }
}

/// A removal between the pull and the root would take the layers away.
#[tokio::test]
async fn a_start_keeps_the_cache_until_its_root_is_made() {
    let home = tempfile::tempdir().unwrap();
    let r = registry(How::BreaksOnce, true, false);
    let store = Arc::new(manager(&r, home.path(), false));
    let config = crate::config::SandboxConfig::builder()
        .name("t")
        .image(format!("{}/test/image:v1", r.host))
        .build();
    // As `nanosb cache prune --all` of another process.
    let other = manager(&r, home.path(), false);
    let steps: Arc<Mutex<Vec<_>>> = Arc::default();
    let seen = steps.clone();
    let step = move |said: &str| {
        let pruned = other.prune(true).map(drop).map_err(|e| e.to_string());
        seen.lock().unwrap().push((said.to_string(), pruned));
    };
    // (The layer here is no archive, so this ends with the root.)
    let made = crate::Sandbox::create_with_manager_progress(config, store, Some(&step)).await;
    made.map(drop).unwrap_err();
    let steps = steps.lock().unwrap().clone();
    assert!(
        steps.iter().any(|(s, _)| s.starts_with("Preparing")),
        "{steps:?}"
    );
    for (step, pruned) in steps {
        assert!(pruned.unwrap_err().contains("busy"), "{step}");
    }
    manager(&r, home.path(), false).prune(true).unwrap();
}

/// The registry has a newer image, and its layer does not come.
#[tokio::test]
async fn a_start_goes_on_with_the_older_image_when_the_newer_does_not_come() {
    let home = tempfile::tempdir().unwrap();
    let r = registry(How::BreaksOnce, true, false);
    let image = format!("{}/test/image:v1", r.host);
    let manager = manager(&r, home.path(), false);
    let old = manager.pull(&image).await.unwrap();
    long_ago(home.path());
    r.newer.store(true, Ordering::SeqCst);

    manager.pull(&image).await.unwrap_err();
    assert_eq!(manager.older_notice(), None);
    let started = manager.pull_for_start(&image, PullPolicy::Always).await;
    assert_eq!(started.unwrap().layers, old.layers);
    let notice = manager.older_notice().unwrap();
    assert!(
        notice.contains("newer") && notice.contains(&image),
        "{notice}"
    );
    // Nothing here to go on with.
    std::fs::remove_dir_all(home.path().join("manifests")).unwrap();
    let started = manager.pull_for_start(&image, PullPolicy::Always).await;
    started.unwrap_err();
}

/// As Docker Hub says it of an account that is locked.
const LOCKED: &str =
    r#"{"details":"toomanyrequests: too many failed login attempts for username or IP address"}"#;

/// Of the token server: whatever its 429 means, a password is not sent again for it.
#[tokio::test]
async fn a_token_server_that_turns_a_password_away_gets_it_once() {
    for (says, told) in [
        (LOCKED, "refuses the sign-in"),
        (RATE, "try again in a minute"),
        (LIMIT, "for each address"),
    ] {
        let home = tempfile::tempdir().unwrap();
        let mut r = registry(How::Token(429, usize::MAX, says, false), true, false);
        r.password = true;
        let why = pull(&r, home.path(), false).await.0.unwrap_err();
        assert_eq!(r.passwords.load(Ordering::SeqCst), 1, "{why}");
        assert!(why.contains(told), "no {told:?} in: {why}");
        assert_eq!(why.contains("a minute"), says == RATE, "{why}");
    }
    // Without one nobody was turned away, whatever words there are: it is asked again.
    for says in [LOCKED, r#"{"details":"too many requests, attempt later"}"#] {
        let home = tempfile::tempdir().unwrap();
        let r = registry(How::Token(429, 1, says, false), true, false);
        let done = pull(&r, home.path(), false).await.0;
        assert_eq!((done, r.passwords.load(Ordering::SeqCst)), (Ok(()), 0));
        let home = tempfile::tempdir().unwrap();
        let r = registry(How::Manifest(429, usize::MAX, says), true, false);
        let why = pull(&r, home.path(), false).await.0.unwrap_err();
        assert_eq!(r.asked.load(Ordering::SeqCst), 3, "{why}");
        assert!(
            why.contains("a minute") && !why.contains("sign-in"),
            "{why}"
        );
    }
    // Without a password a pull limit is told at once.
    let home = tempfile::tempdir().unwrap();
    let r = registry(How::Token(429, usize::MAX, LIMIT, false), true, false);
    let why = pull(&r, home.path(), false).await.0.unwrap_err();
    assert_eq!(r.asked.load(Ordering::SeqCst), 1, "{why}");
    assert!(
        why.contains("rate limit") && why.contains("docker login"),
        "{why}"
    );
}

#[test]
fn what_a_429_means_is_in_its_words_and_not_in_the_address() {
    let e = |url: &str, message: &str| OciDistributionError::ServerError {
        code: 429,
        url: url.into(),
        message: message.into(),
    };
    let soon = e(
        "https://r.example/v2/login/pull-limit-attempts",
        "slow down",
    );
    for signed in [true, false] {
        assert!(passes(&soon, signed) && said(&soon, signed).contains("a minute"));
    }
    let locked = e("https://r.example/v2/a", "Too many login attempts");
    assert!(!passes(&locked, true) && said(&locked, true).contains("refuses the sign-in"));
    assert!(passes(&locked, false) && said(&locked, false).contains("a minute"));
}

/// `reqwest` goes through it then, and a direct connection says nothing.
#[test]
fn a_registry_behind_a_proxy_is_not_looked_for() {
    let matcher = Matcher::builder()
        .https("http://p.example:3128")
        .no("10.0.0.1");
    let matcher = matcher.build();
    let image = |i: &str| i.parse::<Reference>().unwrap();
    assert!(proxied(
        &matcher,
        &image("docker.io/library/alpine:3"),
        false
    ));
    assert!(proxied(&matcher, &image("r.example:5000/a:3"), false));
    assert!(!proxied(&matcher, &image("10.0.0.1:5000/a:3"), false));
    assert!(!proxied(&matcher, &image("r.example:5000/a:3"), true));
}

/// An account may be locked after a few wrong ones.
#[tokio::test]
async fn a_password_is_sent_once_when_there_is_any_answer() {
    let says = r#"{"details":"incorrect username or password"}"#;
    let long = format!("<html>\n{}</html>", "no \n".repeat(500));
    let long: &'static str = long.leak();
    for (code, says, told) in [
        (401, says, "incorrect username or password"),
        (401, "wrong password", "wrong password"),
        (503, long, "<html> no no no"),
    ] {
        let home = tempfile::tempdir().unwrap();
        let mut r = registry(How::Token(code, usize::MAX, says, false), true, false);
        r.password = true;
        let why = pull(&r, home.path(), false).await.0.unwrap_err();
        assert!(why.contains("Not authorized"), "{why}");
        assert!(why.contains(told), "{why}");
        assert!(why.len() < 600 && !why.contains('\n'), "{why}");
        assert_eq!(r.passwords.load(Ordering::SeqCst), 1, "{why}");
        // A public image comes all the same, its layer too.
        let mut r = registry(How::Token(code, usize::MAX, says, true), true, false);
        r.password = true;
        assert_eq!(pull(&r, home.path(), false).await.0, Ok(()));
        assert_eq!(r.passwords.load(Ordering::SeqCst), 1);
    }
    // No answer at all: it may be sent again. One that works gets the image.
    let home = tempfile::tempdir().unwrap();
    let mut r = registry(How::Token(0, 2, "", false), true, false);
    r.password = true;
    assert_eq!(pull(&r, home.path(), false).await.0, Ok(()));
    assert_eq!(r.passwords.load(Ordering::SeqCst), 3);
}

/// The config is a blob too; and the layers that came stay when it does not.
#[tokio::test]
async fn the_config_is_tried_again_too() {
    let home = tempfile::tempdir().unwrap();
    let r = registry(How::Status(503), true, true);
    let why = pull(&r, home.path(), false).await.0.unwrap_err();
    assert!(why.contains("stalled"), "{why}");
    assert_eq!(r.asked.load(Ordering::SeqCst), 3);
    let home = tempfile::tempdir().unwrap();
    let r = registry(How::BreaksOnce, false, true);
    assert_eq!(pull(&r, home.path(), false).await.0, Ok(()));
    assert_eq!(r.asked.load(Ordering::SeqCst), 3, "the layer's two, and it");
}

#[test]
fn every_client_has_timeouts() {
    let config = with_timeouts(ClientConfig::default());
    assert_eq!(config.connect_timeout, Some(CONNECT));
    assert_eq!(config.read_timeout, Some(READ));
}
