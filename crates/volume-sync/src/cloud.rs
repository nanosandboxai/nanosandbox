//! The calls of the cloud's API that a device makes.

use std::path::{Path, PathBuf};
use std::time::Duration;

use base64::Engine;
use nanosb_host::sharing::{Device, Sharing};
use nanosb_volume::VolumeKey;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use ureq::http;
use ureq::tls::{Certificate, RootCerts, TlsConfig};
use ureq::Agent;
use url::Url;
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::credential::Credentials;
use crate::error::{Error, Result};
use crate::secret::Secret;

/// The largest answer of the API that is read.
const MAX_ANSWER: u64 = 4 << 20;

/// The certificates (DER) that a connection trusts.
pub type Roots = Vec<Vec<u8>>;

/// The one way out: every connection of this crate is made by [`Net::send`].
#[derive(Clone)]
pub(crate) struct Net {
    agent: Agent,
    /// Where the switches are. `None` only for signing in, which is the first of them.
    home: Option<PathBuf>,
}

impl Net {
    fn new(home: Option<&Path>, roots: &Roots) -> Self {
        let certs: Vec<Certificate<'static>> = roots
            .iter()
            .map(|der| Certificate::from_der(der).to_owned())
            .collect();
        let tls = TlsConfig::builder()
            .root_certs(RootCerts::new_with_certs(&certs))
            .build();
        let agent = Agent::config_builder()
            .tls_config(tls)
            .http_status_as_error(false)
            // An answer never sends a credential somewhere else.
            .max_redirects(0)
            .max_redirects_will_error(false)
            // As many as pass at once, so that none has to connect again.
            .max_idle_connections(2 * crate::blobs::AT_ONCE)
            .max_idle_connections_per_host(crate::blobs::AT_ONCE)
            .timeout_connect(Some(Duration::from_secs(20)))
            // A block of 1 MiB passes at 4 KiB/s. After a sleep of the device a
            // connection that is gone is noticed by it.
            .timeout_global(Some(Duration::from_secs(300)))
            .build()
            .new_agent();
        Net {
            agent,
            home: home.map(Path::to_path_buf),
        }
    }

    /// Send one request, if this device shares now.
    pub fn send(
        &self,
        request: http::Request<&[u8]>,
        limit: u64,
    ) -> Result<(http::StatusCode, http::HeaderMap, Zeroizing<Vec<u8>>)> {
        if let Some(home) = &self.home {
            active(home)?;
        }
        let place = place_of(request.uri());
        let failed = |e: ureq::Error| match e {
            // They may name the address, with what is behind its "?".
            ureq::Error::BadUri(_) | ureq::Error::Http(_) => {
                Error::Refused(format!("{place} is not an address"))
            }
            e => Error::Unreachable(format!("{place} cannot be reached: {e}")),
        };
        let answer = self.agent.run(request).map_err(&failed)?;
        let (head, mut body) = answer.into_parts();
        let body = body.with_config().limit(limit).read_to_vec();
        Ok((
            head.status,
            head.headers,
            Zeroizing::new(body.map_err(&failed)?),
        ))
    }
}

/// `https://host/path`, without a query: that can hold an access.
fn place_of(uri: &http::Uri) -> String {
    let scheme = uri.scheme_str().unwrap_or_default();
    format!(
        "{scheme}://{}{}",
        uri.host().unwrap_or_default(),
        uri.path()
    )
}

/// This device when it may share now, or [`Error::Off`].
pub fn active(home: &Path) -> Result<Device> {
    let sharing =
        Sharing::load(home).map_err(|e| Error::Off(format!("the settings for sharing: {e}")))?;
    match (sharing.active(), &sharing.device) {
        (Some(device), _) => Ok(device.clone()),
        (None, None) => Err(Error::Off(
            "this device is not signed in to Nanosandbox Cloud".into(),
        )),
        (None, Some(_)) => Err(Error::Off(
            "sharing is off on this device. Turn it on with: nanosb cloud sharing on".into(),
        )),
    }
}

/// Credentials and disks go only over HTTPS. A test runs the API on the device itself.
fn check_address(text: &str) -> Result<Url> {
    let bad = || Error::Refused("the address of the cloud must start with https://".into());
    let url = Url::parse(text).map_err(|_| bad())?;
    let own = match url.host() {
        Some(url::Host::Domain(name)) => name == "localhost",
        Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
        Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
        None => false,
    };
    match url.scheme() {
        "https" => Ok(url),
        "http" if own => Ok(url),
        _ => Err(bad()),
    }
}

/// Who writes to a volume.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Writer {
    /// `sandbox` or `device`.
    pub kind: String,
    pub id: String,
    #[serde(default)]
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct SavedVersion {
    pub id: Uuid,
}

/// A volume in the cloud, as the API describes it.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct CloudVolume {
    pub id: Uuid,
    pub name: String,
    #[serde(default)]
    pub writer: Option<Writer>,
    pub generation: i64,
    #[serde(default)]
    pub current_checkpoint: Option<SavedVersion>,
}

impl CloudVolume {
    pub fn current(&self) -> Option<Uuid> {
        self.current_checkpoint.as_ref().map(|c| c.id)
    }

    pub fn is_written_by(&self, device: Uuid) -> bool {
        let id = device.to_string();
        self.writer
            .as_ref()
            .is_some_and(|w| w.kind == "device" && w.id.eq_ignore_ascii_case(&id))
    }
}

/// The way to the stored data of one volume. Only in memory, and wiped when dropped.
#[derive(Debug)]
pub struct Access {
    pub container_url: Url,
    pub sas: Secret,
    pub key: VolumeKey,
    pub set: Uuid,
    pub generation: i64,
    /// The checkpoint that is current.
    pub checkpoint: Option<Uuid>,
    /// The largest disk that this volume may have.
    pub disk_bytes: u64,
}

/// A checkpoint that was uploaded, for the API to accept.
#[derive(Debug, Clone, Serialize)]
pub struct Save {
    pub generation: i64,
    pub checkpoint_id: Uuid,
    pub previous: Option<Uuid>,
    pub stored_bytes: u64,
    pub reason: nanosb_volume::Reason,
}

/// What the API says of an error (RFC 9457).
#[derive(Default, Deserialize)]
#[serde(default)]
struct Problem {
    #[serde(rename = "type")]
    kind: String,
    detail: String,
    missing_blocks: Vec<String>,
}

/// The API, as this device sees it.
#[derive(Clone)]
pub struct Cloud {
    pub(crate) net: Net,
    api: Url,
    pub device: Device,
    credential: Secret,
}

impl Cloud {
    /// The cloud, when this device is signed in and sharing is on. Opens no connection.
    pub fn open(home: &Path, credentials: &dyn Credentials, roots: &Roots) -> Result<Self> {
        let device = active(home)?;
        let credential = credentials.get(device.id)?.ok_or_else(|| {
            Error::SignedOut("its credential is not in the key store of the system".into())
        })?;
        Ok(Cloud {
            net: Net::new(Some(home), roots),
            api: check_address(&device.api_url)?,
            device,
            credential,
        })
    }

    /// The volumes that this device is linked to.
    pub fn volumes(&self) -> Result<Vec<CloudVolume>> {
        #[derive(Deserialize)]
        struct Page {
            items: Vec<CloudVolume>,
        }
        self.call::<Page>("GET", "", None).map(|page| page.items)
    }

    /// The volume `id`, which this device is linked to.
    pub fn volume(&self, id: Uuid) -> Result<CloudVolume> {
        let mut all = self.volumes()?.into_iter();
        all.find(|v| v.id == id).ok_or(Error::NotFound)
    }

    /// Make a volume in the cloud for one of this device, which gets the right to write.
    pub fn link_new(&self, name: &str, is_home: bool, disk_gib: u64) -> Result<CloudVolume> {
        let kind = if is_home { "home" } else { "extra" };
        let body = serde_json::json!({ "name": name, "kind": kind, "disk_gib": disk_gib });
        self.call("POST", "", Some(body))
    }

    /// Link a volume of the cloud. That gives no right to write.
    pub fn link(&self, id: Uuid) -> Result<CloudVolume> {
        self.call("PUT", &format!("/{id}/link"), None)
    }

    pub fn unlink(&self, id: Uuid) -> Result<()> {
        self.request("DELETE", &format!("/{id}/link"), None)
            .map(|_| ())
    }

    /// Take the right to write, after the version of `generation` was downloaded.
    pub fn take(&self, id: Uuid, generation: i64, take_over: bool) -> Result<CloudVolume> {
        let body = serde_json::json!({ "generation": generation, "take_over": take_over });
        self.call("POST", &format!("/{id}/take"), Some(body))
    }

    /// Give the right to write back, after the last save.
    pub fn give_back(&self, id: Uuid, generation: i64) -> Result<CloudVolume> {
        let body = serde_json::json!({ "generation": generation });
        self.call("POST", &format!("/{id}/return"), Some(body))
    }

    /// Get at the stored data of a volume.
    pub fn access(&self, id: Uuid, write: bool) -> Result<Access> {
        // Borrowed, so that the key is nowhere but in the answer, which is wiped.
        #[derive(Deserialize)]
        struct Answer<'a> {
            container_url: &'a str,
            #[serde(borrow)]
            sas: std::borrow::Cow<'a, str>,
            volume_key: &'a str,
            set_id: Uuid,
            generation: i64,
            checkpoint_id: Option<Uuid>,
            disk_bytes: u64,
        }
        let mode = if write { "write" } else { "read" };
        let body = serde_json::json!({ "mode": mode });
        let answer = self.request("POST", &format!("/{id}/access"), Some(body))?;
        let a: Answer = serde_json::from_slice(&answer).map_err(|_| odd("an access"))?;
        let mut key = Zeroizing::new([0u8; 33]);
        let len = base64::engine::general_purpose::STANDARD
            .decode_slice(a.volume_key, key.as_mut_slice())
            .map_err(|_| odd("a key"))?;
        let key: [u8; 32] = key[..len].try_into().map_err(|_| odd("a key"))?;
        Ok(Access {
            container_url: check_address(a.container_url)?,
            sas: Secret::new(a.sas.into_owned()),
            key: VolumeKey::new(key),
            set: a.set_id,
            generation: a.generation,
            checkpoint: a.checkpoint_id,
            disk_bytes: a.disk_bytes,
        })
    }

    /// Make an uploaded checkpoint the current one. Asked again, the answer is the same.
    pub fn save(&self, id: Uuid, save: &Save) -> Result<()> {
        let body = serde_json::to_value(save).map_err(|_| odd("a save"))?;
        self.request("POST", &format!("/{id}/checkpoints"), Some(body))
            .map(|_| ())
    }

    fn call<T: DeserializeOwned>(
        &self,
        method: &str,
        path: &str,
        body: Option<serde_json::Value>,
    ) -> Result<T> {
        let answer = self.request(method, path, body)?;
        serde_json::from_slice(&answer).map_err(|_| odd("an answer"))
    }

    fn request(
        &self,
        method: &str,
        path: &str,
        body: Option<serde_json::Value>,
    ) -> Result<Zeroizing<Vec<u8>>> {
        let path = format!("/v1/device/volumes{path}");
        let auth = format!("Bearer {}", self.credential.reveal());
        let headers = [("Authorization", Zeroizing::new(auth))];
        call_api(&self.net, &self.api, method, &path, &headers, body)
    }
}

fn odd(what: &str) -> Error {
    Error::Refused(format!(
        "the cloud sent {what} that this version cannot read"
    ))
}

fn call_api(
    net: &Net,
    api: &Url,
    method: &str,
    path: &str,
    headers: &[(&str, Zeroizing<String>)],
    body: Option<serde_json::Value>,
) -> Result<Zeroizing<Vec<u8>>> {
    let url = format!("{}{path}", api.as_str().trim_end_matches('/'));
    let mut request = http::Request::builder().method(method).uri(url);
    for (name, value) in headers {
        let mut value = http::HeaderValue::from_str(value)
            .map_err(|_| Error::Refused("the credential of this device is damaged".into()))?;
        value.set_sensitive(true);
        request = request.header(*name, value);
    }
    let body = body.map(|b| b.to_string());
    if body.is_some() {
        request = request.header("Content-Type", "application/json");
    }
    let request = request
        .body(body.as_deref().unwrap_or_default().as_bytes())
        .map_err(|_| Error::Refused("the address of the cloud is not valid".into()))?;
    let (status, _, answer) = net.send(request, MAX_ANSWER)?;
    match status.is_success() {
        true => Ok(answer),
        false => Err(refusal(status, &answer)),
    }
}

/// The error for an answer that is no success.
fn refusal(status: http::StatusCode, answer: &[u8]) -> Error {
    let problem: Problem = serde_json::from_slice(answer).unwrap_or_default();
    let detail = match problem.detail.is_empty() {
        true => format!("the cloud answered {status}"),
        false => problem.detail,
    };
    let kind = problem.kind.rsplit('/').next().unwrap_or_default();
    match (status.as_u16(), kind) {
        (401, _) => Error::SignedOut(detail),
        (404, "not-found") => Error::NotFound,
        (409, "stale-writer" | "not-current") => Error::LostRight(detail),
        (409, "volume-in-use") => Error::InUse(detail),
        (409, "conflict") => Error::NameTaken(detail),
        (422, "blocks-missing") => Error::BlocksMissing(problem.missing_blocks),
        (408 | 425 | 429 | 500..=599, _) => {
            Error::Unreachable(format!("the cloud cannot answer now: {detail}"))
        }
        _ => Error::Refused(detail),
    }
}

/// The session of a user who is signed in, as the web app has it: the name and value of
/// its cookie. How the command line and the desktop app get one is not decided yet
/// (nanosandboxai/cloud#187).
pub struct UserSession {
    pub cookie: Secret,
}

/// Make this device known to the cloud, and keep its credential in the key store. A
/// device that is known already keeps its volumes and gets a new credential. This is the
/// first switch: nothing is shared by it.
pub fn register(
    home: &Path,
    credentials: &dyn Credentials,
    roots: &Roots,
    api_url: &str,
    session: &UserSession,
    name: &str,
) -> Result<Device> {
    #[derive(Deserialize)]
    struct Issued<'a> {
        id: Uuid,
        name: String,
        credential: &'a str,
    }
    let api = check_address(api_url)?;
    let settings = Sharing::load(home).map_err(Error::io(home))?;
    let net = Net::new(None, roots);
    let origin = api.origin().ascii_serialization();
    let call = |path: &str, body: serde_json::Value| {
        let headers = [
            (
                "Cookie",
                Zeroizing::new(session.cookie.reveal().to_string()),
            ),
            ("Origin", Zeroizing::new(origin.clone())),
        ];
        call_api(&net, &api, "POST", path, &headers, Some(body))
    };
    let known = settings.device.as_ref().filter(|d| d.api_url == api_url);
    let renewed = match known {
        Some(d) => match call(
            &format!("/v1/devices/{}/credential", d.id),
            serde_json::json!({}),
        ) {
            // Revoked, or another user's: this is a new device then.
            Err(Error::NotFound) => None,
            answer => Some(answer?),
        },
        None => None,
    };
    let answer = match renewed {
        Some(answer) => answer,
        None => call("/v1/devices", serde_json::json!({ "name": name }))?,
    };
    let issued: Issued = serde_json::from_slice(&answer).map_err(|_| odd("a device"))?;
    credentials.set(issued.id, &Secret::new(issued.credential.into()))?;
    let device = Device {
        api_url: api_url.into(),
        id: issued.id,
        name: issued.name,
    };
    let settings = Sharing {
        device: Some(device.clone()),
        ..settings
    };
    settings.save(home).map_err(Error::io(home))?;
    Ok(device)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_safe_addresses_are_used() {
        for good in [
            "https://api.example.test",
            "http://127.0.0.1:8080",
            "http://localhost:1",
            "http://[::1]:1",
        ] {
            check_address(good).unwrap();
        }
        for bad in [
            "http://api.example.test",
            "http://localhost.example.test",
            "http://127.0.0.1.example.test",
            "ftp://127.0.0.1",
            "file:///etc",
            "x",
            "",
        ] {
            assert!(check_address(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn refusals_are_told_apart() {
        let of = |status: u16, kind: &str, more: &str| {
            let body = format!(
                r#"{{"type":"https://api.nanosandbox.ai/problems/{kind}","detail":"why"{more}}}"#
            );
            refusal(http::StatusCode::from_u16(status).unwrap(), body.as_bytes())
        };
        for kind in ["stale-writer", "not-current"] {
            assert!(matches!(of(409, kind, ""), Error::LostRight(why) if why == "why"));
        }
        assert!(matches!(of(409, "volume-in-use", ""), Error::InUse(_)));
        assert!(matches!(of(409, "conflict", ""), Error::NameTaken(_)));
        assert!(matches!(of(404, "not-found", ""), Error::NotFound));
        assert!(matches!(of(401, "unauthorized", ""), Error::SignedOut(_)));
        assert!(matches!(of(403, "links-forbidden", ""), Error::Refused(_)));
        assert!(matches!(
            of(422, "checkpoint-invalid", ""),
            Error::Refused(_)
        ));
        let missing = of(422, "blocks-missing", r#","missing_blocks":["ab"]"#);
        assert!(matches!(missing, Error::BlocksMissing(ids) if ids == ["ab"]));
        for status in [429, 500, 503] {
            assert!(of(status, "x", "").passes(), "{status}");
        }
        // Not the API: a proxy, or another server at this address. The volume must
        // not be taken for deleted.
        let status = http::StatusCode::NOT_FOUND;
        assert!(matches!(refusal(status, b"<html>"), Error::Refused(_)));
    }

    #[test]
    fn an_error_names_no_query() {
        let uri = "https://a.test/box/blocks/x?sig=secret".parse().unwrap();
        assert_eq!(place_of(&uri), "https://a.test/box/blocks/x");
    }
}
