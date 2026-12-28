//! `nanosb cloud`, and what `nanosb volume` does with the cloud
//! (`docs/decisions/volume-sharing.md`). Nothing here reaches the cloud or knows the
//! device's credential: the sync process does the work.

use std::path::PathBuf;

use nanosb_host::sharing::{Link, Sharing};
use nanosb_protocol::VolumeInfo;
use nanosb_volume_sync::client::{self, Ask};
use serde::Serialize;

use crate::supervisor::volumes::VolumeRegistry;

fn home() -> PathBuf {
    nanosb_platform::sys::nanosb_home()
}

/// Be the sync process, until there is nothing more to do or sharing is off; or, with
/// [`client::REGISTER`], register this device.
pub fn sync_process() -> anyhow::Result<()> {
    let store = nanosb_volume_sync::credential::SystemKeyStore;
    let roots = runtime::image::trusted_roots();
    if std::env::args().nth(2).as_deref() == Some(client::REGISTER) {
        return nanosb_volume_sync::process::register(&home(), &store, &roots);
    }
    nanosb_platform::process::detach_current_process();
    nanosb_volume_sync::process::run(&home(), Box::new(store), roots)
}

/// Go on with what waits to be sent, for example after a restart of the device.
pub fn go_on() {
    if let Err(e) = client::wake(&home()) {
        eprintln!("nanosb: the saved volumes are not sent to the cloud yet: {e}");
    }
}

/// What the cloud has of a volume.
#[derive(Debug, Serialize)]
pub struct CloudState {
    pub volume: String,
    /// `off`, or as [`Link::state`] says it.
    pub state: String,
    /// The id of the volume in the cloud.
    pub cloud_id: Option<String>,
    pub saved_at_ms: Option<u64>,
    /// Why the last save did not get through.
    pub problem: Option<String>,
    pub notice: Option<String>,
}

fn state_of(name: &str, link: Option<Link>, sharing: &Sharing) -> CloudState {
    let linked = link.as_ref().filter(|l| !l.ended);
    CloudState {
        volume: name.into(),
        state: linked.map_or("off".into(), |l| l.state(sharing)),
        cloud_id: linked.map(|l| l.volume.to_string()),
        saved_at_ms: linked.and_then(|l| l.saved_at_ms),
        problem: linked.and_then(|l| l.problem.clone()),
        notice: link.and_then(|l| l.notice),
    }
}

/// The state of each of `volumes`, in their order.
pub fn states(volumes: &[VolumeInfo]) -> anyhow::Result<Vec<CloudState>> {
    let (sharing, registry) = (Sharing::load(&home())?, VolumeRegistry::new());
    let of = |v: &VolumeInfo| {
        let link = match v.managed {
            true => registry.shared(&v.name)?.link_record()?,
            false => None,
        };
        Ok(state_of(&v.name, link, &sharing))
    };
    volumes.iter().map(of).collect()
}

/// `nanosb cloud status`.
#[derive(Debug, Serialize)]
pub struct Status {
    /// The name of this device in the cloud, when it is signed in.
    pub device: Option<String>,
    pub sharing: bool,
    /// The volumes that are linked, or were.
    pub volumes: Vec<CloudState>,
}

pub fn status() -> anyhow::Result<Status> {
    let sharing = Sharing::load(&home())?;
    let mut volumes = states(&VolumeRegistry::new().list())?;
    volumes.retain(|v| v.cloud_id.is_some() || v.notice.is_some());
    Ok(Status {
        sharing: sharing.active().is_some(),
        device: sharing.device.map(|d| d.name),
        volumes,
    })
}

impl Status {
    pub fn text(&self) -> String {
        let device = match &self.device {
            Some(name) => format!("This device is signed in as '{name}'"),
            None => "This device is not signed in to Nanosandbox Cloud".into(),
        };
        let sharing = match self.sharing {
            true => "Sharing is on: linked volumes are saved to the cloud at each stop",
            false => "Sharing is off: nothing is sent",
        };
        let mut lines = vec![device, sharing.into()];
        for v in &self.volumes {
            let id = v.cloud_id.as_ref().map(|id| format!(" (id {id})"));
            lines.push(format!(
                "  {}: {}{}",
                v.volume,
                v.state,
                id.unwrap_or_default()
            ));
            let more = [&v.problem, &v.notice].into_iter().flatten();
            lines.extend(more.map(|text| format!("    {text}")));
        }
        lines.join("\n")
    }
}

/// The switch for this device.
pub fn set_sharing(on: bool) -> anyhow::Result<()> {
    client::switch(&home(), on)
}

/// What the user is asked before a volume is linked.
pub fn link_question(name: &str) -> anyhow::Result<String> {
    nanosb_volume_sync::cloud::active(&home())?;
    let volume = VolumeRegistry::new().get(name)?;
    // The list of files that look like secrets belongs here (decision V14). Only a VM may
    // look into a disk, and the helper VM for that is not built (nanosandboxai/cloud#119,
    // step D), so the user is told to look.
    Ok(format!(
        "Volume '{name}' ({}) will be saved to Nanosandbox Cloud (Azure, Sweden Central) now and at each stop, encrypted.\n\
         All files in it are sent, also secrets that you or an agent wrote there, such as ~/.ssh, ~/.aws, .env or .netrc.\n\
         This version cannot look for them: check the volume yourself before you go on.\n\
         Link it?",
        crate::volume_cli::usage(&volume)
    ))
}

/// Link the volume, and have it sent. Does not wait for the upload.
pub fn link(name: &str, cloud_name: Option<&str>) -> anyhow::Result<String> {
    let ask = Ask::Link {
        volume: name.into(),
        cloud_name: cloud_name.unwrap_or(name).into(),
    };
    let text = client::ask(&home(), &ask, &mut |_| {})?;
    save_all(name)?;
    client::wake(&home())?;
    Ok(format!(
        "{text}. It is being sent now: see 'nanosb cloud status'"
    ))
}

/// Have all of the volume in a version that waits to be sent.
fn save_all(name: &str) -> anyhow::Result<()> {
    let volume = VolumeRegistry::new().shared(name)?;
    let sandboxes = home().join("sandboxes");
    let flush = || crate::host_volumes::flush_users(&sandboxes, &volume.disk());
    let saved = nanosb_volume_sync::transfer::wait_for_push(&volume, &flush)?;
    if let Some(notice) = saved.and_then(|v| v.notice) {
        eprintln!("{notice}");
    }
    Ok(())
}

pub fn unlink(name: &str) -> anyhow::Result<String> {
    let ask = Ask::Unlink {
        volume: name.into(),
    };
    client::ask(&home(), &ask, &mut |_| {})
}

/// Save the volume to the cloud now, and wait for it.
pub fn push(name: &str, hand_over: bool, progress: &mut dyn FnMut(u64)) -> anyhow::Result<String> {
    // Before a version is made that nobody would send.
    nanosb_volume_sync::cloud::active(&home())?;
    save_all(name)?;
    let ask = Ask::Push {
        volume: name.into(),
        hand_over,
    };
    client::ask(&home(), &ask, progress)
}

/// Continue the volume `what` on this device.
pub fn pull(
    what: &str,
    new_name: Option<&str>,
    take_over: bool,
    progress: &mut dyn FnMut(u64),
) -> anyhow::Result<String> {
    let ask = Ask::Pull {
        volume: what.into(),
        new_name: new_name.map(String::from),
        take_over,
    };
    client::ask(&home(), &ask, progress)
}

#[cfg(test)]
mod tests {
    use super::*;
    use nanosb_host::sharing::Device;

    #[test]
    fn the_status_says_what_is_shared() {
        let mut status = Status {
            device: None,
            sharing: false,
            volumes: Vec::new(),
        };
        assert_eq!(
            status.text(),
            "This device is not signed in to Nanosandbox Cloud\nSharing is off: nothing is sent"
        );
        let id = uuid::Uuid::new_v4();
        let sharing = Sharing {
            on: true,
            device: Some(Device {
                api_url: String::new(),
                id,
                name: "laptop".into(),
            }),
        };
        let mut link = Link::new(id, id);
        link.problem = Some("no network".into());
        status.volumes = vec![
            state_of("shop", Some(link.clone()), &sharing),
            state_of("notes", None, &sharing),
        ];
        assert_eq!(status.volumes[1].state, "off");
        let text = status.text();
        let want = format!("  shop: linked, not saved (id {id})\n    no network\n  notes: off");
        assert!(text.ends_with(&want), "{text}");
        (link.ended, link.notice) = (true, Some("it is gone".into()));
        let left = state_of("shop", Some(link), &sharing);
        assert_eq!((left.state.as_str(), left.cloud_id), ("off", None));
        assert_eq!(left.notice.as_deref(), Some("it is gone"));
    }
}
