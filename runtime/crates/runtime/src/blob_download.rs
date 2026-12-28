//! Asking a registry for an image's manifest, and
//! downloading one blob of an image (a layer, its config) so that a
//! connection that breaks or goes silent costs a pause, not the image: each
//! client has timeouts ([`with_timeouts`]), and a blob is tried again from
//! where it stopped. Each try asks the registry itself: the address it sent the
//! last one to may have expired, or not be there yet.

use std::io::SeekFrom;
use std::path::Path;
use std::time::Duration;

use futures_util::StreamExt;
use hyper_util::client::proxy::matcher::Matcher;
use oci_client::client::{BlobResponse, ClientConfig, SizedStream};
use oci_client::errors::{DigestError, OciDistributionError, OciErrorCode};
use oci_client::manifest::{OciDescriptor, OciImageManifest};
use oci_client::secrets::RegistryAuth;
use oci_client::{Client, Reference, RegistryOperation};
use tokio::io::{AsyncSeekExt, AsyncWriteExt};
use tracing::warn;

use crate::image::{report, ImageManager, PullProgressFn};

/// How long a connection may take to be made.
const CONNECT: Duration = Duration::from_secs(15);

/// How long a connection may go without a byte.
const READ: Duration = Duration::from_secs(30);

/// How often a manifest is tried, and a blob without getting any further.
pub(crate) const TRIES: u32 = 3;

/// How long a sandbox start waits for a registry's word on an image that is here
/// already: the token and the manifest together. (Not the sign-in: Docker's credential
/// helper may be asking the user.)
pub(crate) const ASK: Duration = Duration::from_millis(if cfg!(test) { 1000 } else { 5000 });

/// The pause after the first failure; the next is twice as long.
const PAUSE: Duration = Duration::from_millis(if cfg!(test) { 20 } else { 1000 });

/// From when on a start says that nothing answers: not at each one of somebody offline.
pub(crate) const OFFLINE: Duration = Duration::from_secs(24 * 3600);

/// The first pause when the registry has too many requests.
const BUSY: Duration = Duration::from_millis(if cfg!(test) { 40 } else { 2000 });

/// Report every this many bytes.
const PROGRESS_STEP: u64 = 256 * 1024;

#[cfg(test)]
thread_local! {
    /// The read timeout of clients made on this thread, for tests.
    pub(crate) static READ_IN_TESTS: std::cell::Cell<Option<Duration>> =
        const { std::cell::Cell::new(None) };
}

/// `config` with the timeouts every registry client has: by default
/// `oci-client` waits for ever.
pub(crate) fn with_timeouts(mut config: ClientConfig) -> ClientConfig {
    config.connect_timeout = Some(CONNECT);
    config.read_timeout = Some(READ);
    #[cfg(test)]
    if let Some(read) = READ_IN_TESTS.get() {
        config.read_timeout = Some(read);
    }
    config
}

/// Why a try did not get the blob.
enum Failed {
    /// The connection, or a server that has trouble: another try may do, after this
    /// pause.
    Passing(String, Duration),
    /// It will be the same the next time.
    Final(String),
}

/// Whether `e` is no answer in time.
fn timed_out(e: &(dyn std::error::Error + 'static)) -> bool {
    let mut at = Some(e);
    while let Some(e) = at {
        let io = e.downcast_ref::<std::io::Error>();
        if io.is_some_and(|e| e.kind() == std::io::ErrorKind::TimedOut) {
            return true;
        }
        // (An error of `reqwest`, whose version is `oci-client`'s, and of
        // `io::Error::other`, which hides what is in it from `source`.)
        if let Some(inner) = io.and_then(|e| e.get_ref()) {
            if timed_out(inner) {
                return true;
            }
        }
        if e.to_string().contains("operation timed out") {
            return true;
        }
        at = e.source();
    }
    false
}

/// What a registry means that has had too many requests.
#[derive(Clone, Copy, PartialEq)]
enum Limit {
    /// So many in a second or a minute: a few seconds help.
    Soon,
    /// So many pulls of an account or an address in hours: waiting does not help, and
    /// each try counts.
    Pulls,
}

/// The server's own words in `e`, in small letters.
fn words(e: &OciDistributionError) -> String {
    let words = match e {
        OciDistributionError::ServerError { message, .. } => message.clone(),
        OciDistributionError::RegistryError { envelope, .. } => envelope.to_string(),
        OciDistributionError::AuthenticationFailure(text) => text.clone(),
        _ => String::new(),
    };
    words.to_lowercase()
}

fn says(e: &OciDistributionError, any: &[&str]) -> bool {
    let words = words(e);
    any.iter().any(|w| words.contains(w))
}

/// Whether `e` says 429. (`oci-client` keeps no header of an answer, so what the registry
/// says in `Retry-After` is not known here, and no status of a token server's.)
fn too_many(e: &OciDistributionError) -> bool {
    match e {
        OciDistributionError::ServerError { code, .. } => *code == 429,
        OciDistributionError::RegistryError { envelope, .. } => {
            let mut errors = envelope.errors.iter();
            errors.any(|e| e.code == OciErrorCode::Toomanyrequests)
        }
        _ => says(
            e,
            &["toomanyrequests", "too many requests", "rate exceeded"],
        ),
    }
}

/// Whether `e` turns the sign-in away, as Docker Hub does with 429 after many wrong ones.
/// Only a request that was `signed`, with a password, can be told that: without one the words
/// are only words.
fn sign_in_refused(e: &OciDistributionError, signed: bool) -> bool {
    signed && too_many(e) && says(e, &["login", "attempt"])
}

fn limit(e: &OciDistributionError, signed: bool) -> Option<Limit> {
    let pulls = says(e, &["pull rate limit", "pull limit", "download rate limit"]);
    match (too_many(e), pulls) {
        (false, _) => None,
        (true, true) => Some(Limit::Pulls),
        (true, false) if sign_in_refused(e, signed) => None,
        (true, false) => Some(Limit::Soon),
    }
}

/// What helps against `e`.
fn hint(e: &OciDistributionError, signed: bool) -> &'static str {
    match limit(e, signed) {
        Some(Limit::Pulls) => {
            ". The registry allows only so many pulls for each address in a certain time. Try \
             again later, or sign in with `docker login`: an account has a limit of its own"
        }
        Some(Limit::Soon) => {
            ". The registry has too many requests at the moment: try again in a minute"
        }
        None if sign_in_refused(e, signed) => {
            ". The registry refuses the sign-in for now: wait before you try again, and check it \
             with `docker login`"
        }
        None => "",
    }
}

/// What the user reads of `e`.
fn said(e: &OciDistributionError, signed: bool) -> String {
    match timed_out(e) {
        true => "it went silent".to_string(),
        false => format!("{e}{}", hint(e, signed)),
    }
}

/// [`said`], with no more of the server's words than one line has.
fn said_short(e: &OciDistributionError, signed: bool) -> String {
    match timed_out(e) {
        true => said(e, signed),
        false => format!("{}{}", short(&e.to_string()), hint(e, signed)),
    }
}

/// No answer, one that broke off, or a server that has trouble or too much to do: another
/// try may do.
fn passes(e: &OciDistributionError, signed: bool) -> bool {
    match e {
        OciDistributionError::RequestError(e) => e.status().is_none(),
        OciDistributionError::ServerError { code, .. } if *code >= 500 => true,
        OciDistributionError::IoError(_) => true,
        _ => limit(e, signed) == Some(Limit::Soon),
    }
}

/// The first pause after `e`: `usual`, or more for a registry with too many requests.
fn pause(e: &OciDistributionError, signed: bool, usual: Duration) -> Duration {
    match limit(e, signed) {
        Some(_) => usual.max(BUSY),
        None => usual,
    }
}

/// `text` on one line, and no more of it than fits there.
fn short(text: &str) -> String {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    match line.char_indices().nth(200) {
        Some((end, _)) => format!("{}…", &line[..end]),
        None => line,
    }
}

/// Whether a server answered `e`, and not the connection.
fn answered(e: &OciDistributionError) -> bool {
    match e {
        OciDistributionError::RequestError(e) => e.is_body() || e.is_decode(),
        _ => true,
    }
}

/// Whether the registry of `image` itself said nothing when it was asked where its tokens
/// are: then it has no manifest to give either.
fn out_of_reach(image: &Reference, e: &OciDistributionError) -> bool {
    let OciDistributionError::RequestError(why) = e else {
        return false;
    };
    let asked = why.url().filter(|_| !answered(e));
    let host = image.resolve_registry();
    asked.is_some_and(|url| url.path() == "/v2/" && host.starts_with(url.host_str().unwrap_or("?")))
}

/// Why there is no manifest.
#[derive(Debug)]
pub(crate) struct NoManifest {
    pub why: String,
    /// Nothing answers there: this computer may be offline.
    pub nobody: bool,
}

impl From<String> for NoManifest {
    fn from(why: String) -> Self {
        let nobody = false;
        Self { why, nobody }
    }
}

/// Whether no connection could be made to anything: no network, no such name, or
/// nothing that listens. (A server whose certificate is refused is there.)
fn nobody(e: &OciDistributionError) -> bool {
    use std::io::ErrorKind::*;
    let OciDistributionError::RequestError(e) = e else {
        return false;
    };
    let mut at: Option<&(dyn std::error::Error + 'static)> = Some(e);
    while let Some(e) = at {
        let io = e.downcast_ref::<std::io::Error>().map(|e| e.kind());
        let none = [
            ConnectionRefused,
            NetworkUnreachable,
            HostUnreachable,
            NetworkDown,
        ];
        // (`reqwest`'s for a name that nobody knows, or that nobody can be asked for.)
        if io.is_some_and(|k| none.contains(&k)) || e.to_string() == "dns error" {
            return true;
        }
        at = e.source();
    }
    false
}

/// Where the registry of `image` is.
fn address(image: &Reference, http: bool) -> String {
    let host = image.resolve_registry();
    let port = host.rsplit_once(':').map(|(_, port)| port.parse::<u16>());
    match port {
        Some(Ok(_)) => host.to_string(),
        _ => format!("{host}:{}", if http { 80 } else { 443 }),
    }
}

/// Whether `reqwest` asks the registry of `image` through a proxy.
fn proxied(matcher: &Matcher, image: &Reference, http: bool) -> bool {
    let scheme = if http { "http" } else { "https" };
    let url = format!("{scheme}://{}/", address(image, http)).parse();
    url.is_ok_and(|url| matcher.intercept(&url).is_some())
}

/// Whether anything takes a connection at the registry of `image` within `limit`. The
/// question itself can't tell when its time is up: Windows says only after about two
/// seconds that a connection is refused, a name's addresses are tried one after the
/// other, and a name server may be silent. Behind a proxy nobody knows: it may be there.
pub(crate) async fn reachable(image: &Reference, http: bool, limit: Duration) -> bool {
    // (The same settings that `reqwest` reads.)
    if proxied(&Matcher::from_system(), image, http) {
        return true;
    }
    let at = address(image, http);
    let connect = async {
        let all = tokio::net::lookup_host(at).await.ok()?;
        let all = all.map(|a| Box::pin(tokio::net::TcpStream::connect(a)));
        let all: Vec<_> = all.collect();
        if all.is_empty() {
            return None;
        }
        futures_util::future::select_ok(all).await.ok()
    };
    tokio::time::timeout(limit, connect)
        .await
        .ok()
        .flatten()
        .is_some()
}

fn tried(why: String, tries: u32) -> String {
    match tries {
        1 => why,
        _ => format!("{why} (tried {tries} times)"),
    }
}

/// The manifest of `image` for this computer, and its digest, in `most` tries. When the sign-in `auth` is
/// refused, `client` becomes what `stranger` makes: one that knows no sign-in.
///
/// The token that most registries want is asked for first: `oci-client` goes on without
/// one that does not come, and says no more than 401.
pub(crate) async fn manifest(
    client: &mut Client,
    stranger: impl Fn() -> Result<Client, String>,
    image: &Reference,
    auth: &RegistryAuth,
    most: u32,
) -> Result<(OciImageManifest, String), NoManifest> {
    let mut auth = auth;
    let mut refused = None;
    let mut tries = 0;
    loop {
        tries += 1;
        let mut no_token = refused.clone();
        let signed = matches!(auth, RegistryAuth::Basic(..));
        if refused.is_none() {
            if let Err(e) = client.auth(image, auth, RegistryOperation::Pull).await {
                let why = format!("No token: {}", said_short(&e, signed));
                if signed && answered(&e) {
                    // Never the same password again, whatever the answer means: a few
                    // wrong ones can lock an account. The image may be a public one.
                    warn!("{image}: the sign-in is not taken; going on without it. {why}");
                    (*client, auth) = (stranger()?, &RegistryAuth::Anonymous);
                    refused = Some(why.clone());
                } else if limit(&e, signed) == Some(Limit::Pulls) {
                    return Err(why.into());
                } else if tries < most {
                    warn!("{image}: {why}; trying again");
                    tokio::time::sleep(pause(&e, signed, PAUSE / 2) * tries).await;
                    continue;
                } else if out_of_reach(image, &e) {
                    return Err(NoManifest {
                        why: tried(said(&e, signed), tries),
                        nobody: nobody(&e),
                    });
                }
                no_token = Some(why);
            }
        }
        let e = match client.pull_image_manifest(image, auth).await {
            Ok(manifest) => return Ok(manifest),
            Err(e) => e,
        };
        let why = match no_token {
            Some(no_token) if answered(&e) => format!("{}. {no_token}", said(&e, signed)),
            _ => said(&e, signed),
        };
        if !passes(&e, signed) {
            return Err(why.into());
        }
        if tries >= most {
            return Err(NoManifest {
                why: tried(why, tries),
                nobody: nobody(&e),
            });
        }
        warn!("manifest of {image}: {why}; trying again");
        // (Shorter than for a blob: an image that is here already waits for it.)
        tokio::time::sleep(pause(&e, signed, PAUSE / 2) * tries).await;
    }
}

/// Of a blob.
impl From<OciDistributionError> for Failed {
    fn from(e: OciDistributionError) -> Self {
        // The manifest names a blob: it is there, or will be.
        let missing = match &e {
            OciDistributionError::ServerError { code, .. } => *code == 404,
            OciDistributionError::RegistryError { envelope, .. } => {
                let mut errors = envelope.errors.iter();
                errors.any(|e| e.code == OciErrorCode::BlobUnknown)
            }
            _ => false,
        };
        // (A sign-in was taken for the manifest a moment ago, if there is one.)
        let signed = false;
        match missing || passes(&e, signed) {
            true => Failed::Passing(said(&e, signed), pause(&e, signed, PAUSE)),
            false => Failed::Final(said(&e, signed)),
        }
    }
}

/// Download the blob `what` of `image` to the new file `at`, and check its
/// digest. Returns its size. Progress goes to `on_progress`, only forward.
pub(crate) async fn download(
    client: &Client,
    image: &Reference,
    what: &OciDescriptor,
    at: &Path,
    on_progress: &Option<PullProgressFn>,
) -> Result<u64, String> {
    let total = what.size.max(0) as u64;
    let on_disk = |e: std::io::Error| format!("writing {}: {e}", at.display());
    let mut file = tokio::fs::File::create(at).await.map_err(on_disk)?;
    let mut blob = Blob {
        what,
        total,
        here: 0,
        reported: 0,
        on_progress,
    };
    report(on_progress, &what.digest, 0, total, false);
    let mut furthest = 0;
    let mut tries = 0;
    let mut again_whole = true;
    loop {
        let from = blob.here;
        let mut failed = blob.once(client, image, &mut file).await.err();
        if failed.is_none() {
            file.flush().await.map_err(on_disk)?;
            file.sync_all().await.map_err(on_disk)?;
            let (path, digest) = (at.to_path_buf(), what.digest.clone());
            let checked = tokio::task::spawn_blocking(move || {
                ImageManager::verify_blob_sha256(&path, &digest)
            });
            let checked = checked.await.map_err(|e| e.to_string())?;
            match checked {
                Ok(()) => return Ok(blob.here),
                // Two halves that do not fit: once more, in one piece.
                Err(e) if from > 0 && again_whole => {
                    again_whole = false;
                    blob.start_over(&mut file).await.map_err(on_disk)?;
                    failed = Some(Failed::Passing(e.to_string(), PAUSE));
                }
                Err(e) => return Err(e.to_string()),
            }
        }
        let (why, pause) = match failed {
            Some(Failed::Passing(why, pause)) => (why, pause),
            Some(Failed::Final(why)) => return Err(why),
            None => continue,
        };
        // A slow connection that breaks every now and then gets there.
        if blob.here > furthest {
            (furthest, tries) = (blob.here, 0);
        }
        tries += 1;
        if tries >= TRIES {
            return Err(format!(
                "the download stalled: {why} (tried {TRIES} times without getting any further). \
                 Try again: it goes on with the parts that are here already"
            ));
        }
        warn!(
            "blob {} at {}/{total}: {why}; trying again",
            what.digest, blob.here
        );
        tokio::time::sleep(pause * tries).await;
    }
}

struct Blob<'a> {
    what: &'a OciDescriptor,
    total: u64,
    /// Bytes in the file.
    here: u64,
    reported: u64,
    on_progress: &'a Option<PullProgressFn>,
}

impl Blob<'_> {
    async fn start_over(&mut self, file: &mut tokio::fs::File) -> std::io::Result<()> {
        self.here = 0;
        file.set_len(0).await?;
        file.seek(SeekFrom::Start(0)).await.map(|_| ())
    }

    /// Get what is missing.
    async fn once(
        &mut self,
        client: &Client,
        image: &Reference,
        file: &mut tokio::fs::File,
    ) -> Result<(), Failed> {
        let on_disk = |e: std::io::Error| Failed::Final(format!("writing it: {e}"));
        let mut stream: SizedStream = if self.here == 0 {
            client.pull_blob_stream(image, self.what).await?
        } else if self.here == self.total {
            return Ok(());
        } else {
            let answer = client
                .pull_blob_stream_partial(image, self.what, self.here, None)
                .await?;
            match answer {
                BlobResponse::Partial(rest) => rest,
                // This registry only sends all of it.
                BlobResponse::Full(all) => {
                    self.start_over(file).await.map_err(on_disk)?;
                    all
                }
            }
        };
        while let Some(bytes) = stream.next().await {
            let bytes = match bytes {
                Ok(bytes) => bytes,
                Err(e) => {
                    // What came is kept.
                    file.flush().await.map_err(on_disk)?;
                    let wrong = e.get_ref().is_some_and(|e| e.is::<DigestError>());
                    return Err(match wrong {
                        true => Failed::Final(e.to_string()),
                        false => OciDistributionError::IoError(e).into(),
                    });
                }
            };
            file.write_all(&bytes).await.map_err(on_disk)?;
            self.here += bytes.len() as u64;
            let now = self.here.min(self.total);
            if now >= self.reported + PROGRESS_STEP {
                self.reported = now;
                report(self.on_progress, &self.what.digest, now, self.total, false);
            }
        }
        Ok(())
    }
}

#[cfg(test)]
#[path = "blob_download_tests.rs"]
mod tests;
