//! The home volume of a project in the app ([`nanosb_host::home_volume`]): what the
//! New sandbox sheet asks when it is in use, the same question on a pane whose create
//! met one, and the home of a sandbox that is made again.

use std::path::Path;

use nanosb_client::SandboxClient;
use nanosb_host::agent::{CreateAgent, CreatedAgent};
use nanosb_host::home_volume::{plan, record, recorded, Claim, InUse};
use nanosb_host::volumes::{VolumeError, VolumeRegistry};
use sandbox::HomeVolume;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// Which home a new sandbox of a project gets ([`HomeVolume`]).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub enum HomeChoice {
    /// The project's home volume; the user is asked when it is in use.
    #[default]
    Auto,
    /// The same, or a copy of it when it is in use.
    Copy,
    /// An empty home that ends with the sandbox.
    Off,
}

impl From<HomeChoice> for HomeVolume {
    fn from(choice: HomeChoice) -> Self {
        match choice {
            HomeChoice::Auto => HomeVolume::Auto,
            HomeChoice::Copy => HomeVolume::Copy,
            HomeChoice::Off => HomeVolume::Off,
        }
    }
}

/// A home that is not the project's own ([`sandbox::OtherHome`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub enum OtherHome {
    /// This shared volume.
    Volume(String),
    /// A new one, which belongs to no project.
    New,
}

impl From<OtherHome> for sandbox::OtherHome {
    fn from(other: OtherHome) -> Self {
        match other {
            OtherHome::Volume(name) => Self::Volume(name),
            OtherHome::New => Self::New,
        }
    }
}

/// A create stopped because another sandbox writes to the home it would get. The user
/// chooses how to go on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct HomeInUse {
    pub volume: String,
    /// The sandbox that writes to it, where that is known.
    pub by: Option<String>,
}

impl HomeInUse {
    /// What `e` says of a home in use, if that is why a create failed.
    pub fn of(e: &anyhow::Error) -> Option<Self> {
        e.downcast_ref::<InUse>().map(|used| Self {
            volume: used.volume.clone(),
            by: used.by.clone(),
        })
    }
}

/// What the New sandbox sheet says of the project's home volume.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct HomeCheck {
    pub volume: String,
    /// Another sandbox writes to it: the user has to choose.
    pub in_use: bool,
    /// The sandbox that writes to it, where that is known.
    pub by: Option<String>,
    /// That sandbox has a pane, which can be opened instead.
    pub has_pane: bool,
}

/// The home volume a new sandbox would get.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HomeFound {
    /// Its home ends with it.
    None,
    /// The project has none yet, so one with this name is made.
    New(String),
    Kept(HomeCheck),
}

/// The home volume a new sandbox of `config` in `sandbox_dir` would get. Nothing is made.
pub fn check(
    config: &mut sandbox::AgentSandboxConfig,
    sandbox_dir: &Path,
    volumes: &VolumeRegistry,
    panes: &[crate::store::Pane],
) -> anyhow::Result<HomeFound> {
    config.home_volume = HomeVolume::Auto;
    let home = match nanosb_host::home_volume::attach(config, sandbox_dir, volumes) {
        Ok(home) => home,
        Err(e) => {
            let Some(used) = HomeInUse::of(&e) else {
                return Err(e);
            };
            let has_pane = panes.iter().any(|p| used.by.as_ref() == Some(&p.sandbox));
            return Ok(HomeFound::Kept(HomeCheck {
                volume: used.volume,
                in_use: true,
                by: used.by,
                has_pane,
            }));
        }
    };
    Ok(match home {
        None => HomeFound::None,
        Some(home) if volumes.get(&home.volume).is_err() => HomeFound::New(home.volume),
        Some(home) => HomeFound::Kept(HomeCheck {
            volume: home.volume,
            in_use: false,
            by: None,
            has_pane: false,
        }),
    })
}

/// [`nanosb_host::agent::create_agent`], for a sandbox that is made again too: when
/// another sandbox writes to the home it had by now, the user is asked ([`InUse`]) and
/// gets what they chose.
pub fn create(req: CreateAgent) -> anyhow::Result<CreatedAgent> {
    let dir = nanosb_host::supervisor::sandbox_dir(&req.name);
    let sandboxes = nanosb_host::supervisor::sandboxes_root();
    let volumes = VolumeRegistry::new();
    let flushed = |disk: &Path| flush(&sandboxes, disk);
    // Held until it runs.
    let _claim = again(&req.config, &dir, &volumes, &flushed)?;
    nanosb_host::agent::create_agent(req)
}

/// Settle the home of the sandbox in `dir`, if it exists and had a home volume. That
/// one is kept when it is free; the claim is `None` when it needs none.
fn again(
    config: &sandbox::AgentSandboxConfig,
    dir: &Path,
    volumes: &VolumeRegistry,
    flush: &dyn Fn(&Path) -> Option<String>,
) -> anyhow::Result<Option<Claim>> {
    let Some(volume) = recorded(dir).and_then(|m| m.volume) else {
        return Ok(None);
    };
    let sandboxes = dir.parent().unwrap_or(dir);
    let shared = volumes.shared(&volume)?;
    let mut by = nanosb_host::mounts::running_mounts_of(sandboxes, &shared.disk())
        .into_iter()
        .map(|user| user.sandbox)
        .filter(|name| *name != config.sandbox.name);
    let mut used = by.next().map(Some);
    if used.is_none() && shared.in_use()? {
        used = Some(None);
    }
    if used.is_none() {
        // The project's own home can be promised to a sandbox that starts.
        // (One that was chosen is asked for by its name: a new one has been made by now.)
        let owner = config.home_owner.clone().map(|o| sandbox::HomeOwner {
            other: o.other.map(|_| sandbox::OtherHome::Volume(volume.clone())),
            ..o
        });
        match plan(
            &config.sandbox,
            HomeVolume::Auto,
            owner.as_ref(),
            volumes,
            sandboxes,
        ) {
            Ok(Some(home)) if home.volume == volume => match home.claim(volumes) {
                Ok(claim) => return Ok(Some(claim)),
                Err(e) => match HomeInUse::of(&e) {
                    Some(in_use) => used = Some(in_use.by),
                    None => return Err(e),
                },
            },
            Ok(_) => return Ok(None),
            Err(e) => match HomeInUse::of(&e) {
                Some(in_use) if in_use.volume == volume => used = Some(in_use.by),
                // Another volume is the project's home by now.
                Some(_) => return Ok(None),
                None => return Err(e),
            },
        }
    }
    let by = used.flatten();
    match config.home_volume {
        HomeVolume::Auto => return Err(InUse { volume, by }.into()),
        HomeVolume::Off => record(dir, &volume, None)?,
        HomeVolume::Copy => {
            let flushed = || flush(&shared.disk());
            let copy = (1..)
                .map(|n| format!("{volume} (copy {n})"))
                .find_map(
                    |name| match volumes.copy_or_saved(&volume, &name, &flushed) {
                        Err(VolumeError::AlreadyExists(_) | VolumeError::Incomplete(_)) => None,
                        made => Some(made),
                    },
                )
                .expect("there are more names than volumes")
                .map_err(|e| anyhow::anyhow!("the home volume '{volume}': {e}"))?;
            let disk = volumes.shared(&copy.name)?.disk();
            record(dir, &volume, Some((&copy.name, &disk)))?;
        }
    }
    Ok(None)
}

/// Have the sandboxes that write to `disk` write everything to it before it is copied.
/// What the user should know when one could not.
pub fn flush(sandboxes: &Path, disk: &Path) -> Option<String> {
    let socket = nanosb_host::supervisor::nanosb_home().join(crate::runtime_mgr::HELPER_SOCKET);
    let users = nanosb_host::mounts::running_mounts_of(sandboxes, disk);
    let client = SandboxClient::connect(&socket).map_err(|e| e.to_string());
    users.into_iter().find_map(|user| {
        let synced = client.as_ref().map_err(Clone::clone).and_then(|c| {
            let done = c.sandbox(&user.sandbox).exec("sync", &[]);
            done.map_err(|e| e.to_string())
        });
        let why = match synced {
            Ok(done) if done.exit_code == 0 => return None,
            Ok(done) => done.stderr,
            Err(e) => e,
        };
        Some(format!(
            "'{}' did not write everything to its home first, so its last seconds can be missing in the copy: {why}",
            user.sandbox
        ))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::new_agent::{create_check, CheckContext, CheckField, CreateCheck};
    use crate::new_agent::{FreeResources, NewAgentReq};
    use crate::store::{NewPane, Store};
    use std::path::PathBuf;

    struct Host {
        _tmp: tempfile::TempDir,
        volumes: VolumeRegistry,
        sandboxes: PathBuf,
        project: PathBuf,
    }

    fn host() -> Host {
        let tmp = tempfile::tempdir().unwrap();
        let project = tmp.path().join("shop");
        std::fs::create_dir_all(&project).unwrap();
        Host {
            volumes: VolumeRegistry::with_root(tmp.path().join("volumes")),
            sandboxes: tmp.path().join("sandboxes"),
            project,
            _tmp: tmp,
        }
    }

    impl Host {
        fn config(&self, name: &str) -> sandbox::AgentSandboxConfig {
            let mut c = sandbox::AgentSandboxConfig::builder()
                .name(name)
                .project(&self.project, None)
                .build();
            c.agent_type = Some(sandbox::AgentType::Claude);
            c
        }

        /// A new sandbox of the project starts: the claim is held until it runs.
        fn starts(&self, name: &str) -> Claim {
            let mut c = self.config(name);
            let dir = self.sandboxes.join(name);
            // A child that another test starts has the lock file open until its exec,
            // so a lock given up a moment ago can still be held.
            let until = std::time::Instant::now() + std::time::Duration::from_secs(5);
            let home = loop {
                match nanosb_host::home_volume::attach(&mut c, &dir, &self.volumes) {
                    Err(e) if HomeInUse::of(&e).is_some() && std::time::Instant::now() < until => {
                        std::thread::sleep(std::time::Duration::from_millis(5));
                    }
                    home => break home.unwrap().unwrap(),
                }
            };
            let claim = home.make(&self.volumes, &|_| None);
            std::fs::create_dir_all(&dir).unwrap();
            let text = serde_json::to_string(&c.sandbox).unwrap();
            std::fs::write(dir.join("config.json"), text).unwrap();
            claim.unwrap()
        }

        fn check(&self, req: &NewAgentReq, panes: &[crate::store::Pane]) -> Option<HomeCheck> {
            self.checked(req, panes).home
        }

        fn checked(&self, req: &NewAgentReq, panes: &[crate::store::Pane]) -> CreateCheck {
            let ctx = CheckContext {
                sandboxes_root: &self.sandboxes,
                panes,
                env: &[],
                secrets: &[],
                free: FreeResources::default(),
                volumes: &self.volumes,
            };
            create_check(req, &ctx)
        }

        fn again(&self, name: &str, choice: HomeVolume) -> anyhow::Result<(Option<Claim>, String)> {
            let mut c = self.config(name);
            c.home_volume = choice;
            let dir = self.sandboxes.join(name);
            let claim = again(&c, &dir, &self.volumes, &|_| None)?;
            // As `create_agent` goes on.
            assert!(
                nanosb_host::home_volume::attach(&mut c, &dir, &self.volumes)?.is_none(),
                "it exists"
            );
            let volumes: Vec<String> = c
                .sandbox
                .mounts
                .into_iter()
                .flat_map(|m| m.volume)
                .collect();
            Ok((claim, volumes.join(",")))
        }
    }

    #[test]
    fn a_new_home_has_the_name_that_was_typed_when_it_is_free() {
        let h = host();
        let req = |name: &str| NewAgentReq {
            agent: "claude".into(),
            project: Some(h.project.clone()),
            home_name: Some(name.into()),
            ..Default::default()
        };
        let says = |req: &NewAgentReq| {
            let c = h.checked(req, &[]);
            let home = c.errors.into_iter().filter(|e| e.field == CheckField::Home);
            let why: Vec<String> = home.map(|e| e.message).collect();
            (c.new_home.unwrap_or_default(), why.join(" "))
        };
        assert_eq!(says(&req(" ")), ("shop".into(), String::new()));
        assert_eq!(says(&req("tools.v2")), ("tools.v2".into(), String::new()));
        assert_eq!(says(&req("my tools")).1, "Letters, digits, . _ - only");
        h.volumes
            .create_home("Tools", Some("/code/other"), 64 << 20)
            .unwrap();
        assert_eq!(says(&req("tools")).1, "Another volume has this name.");
        let off = NewAgentReq {
            home_volume: HomeChoice::Off,
            ..req("tools")
        };
        assert_eq!(says(&off).1, "");

        // Its next sandbox finds it by the project, whatever name is typed then.
        drop(h.starts("web"));
        let next = h.checked(&req("other"), &[]);
        assert_eq!(next.home.unwrap().volume, "shop");
        assert_eq!(next.new_home, None);
    }

    #[test]
    fn another_volume_than_the_projects_can_be_chosen() {
        let h = host();
        drop(h.starts("web"));
        h.volumes
            .create_home("tools", Some("/code/other"), 64 << 20)
            .unwrap();
        let req = |other: OtherHome| NewAgentReq {
            agent: "claude".into(),
            project: Some(h.project.clone()),
            home_other: Some(other),
            ..Default::default()
        };
        let c = h.checked(&req(OtherHome::Volume("tools".into())), &[]);
        assert_eq!(c.home.unwrap().volume, "tools");
        assert_eq!(c.own_home.as_deref(), Some("shop"));

        let new = |name: &str| {
            let mut req = req(OtherHome::New);
            req.home_name = Some(name.into()).filter(|n: &String| !n.is_empty());
            let c = h.checked(&req, &[]);
            let why = c.errors.into_iter().find(|e| e.field == CheckField::Home);
            let why = why.map_or_else(String::new, |e| e.message);
            (c.new_home.unwrap(), why, c.own_home.unwrap())
        };
        assert_eq!(new(""), ("shop-2".into(), String::new(), "shop".into()));
        assert_eq!(new("mine").0, "mine");
        assert_eq!(new("tools").1, "Another volume has this name.");

        let gone = h.checked(&req(OtherHome::Volume("old".into())), &[]);
        assert_eq!(gone.errors[0].message, "This volume is not there any more.");
        let off = NewAgentReq {
            home_volume: HomeChoice::Off,
            ..req(OtherHome::Volume("old".into()))
        };
        assert!(h.checked(&off, &[]).errors.is_empty());
    }

    #[test]
    fn the_sheet_hears_of_a_home_with_files_and_of_one_in_use() {
        let h = host();
        let req = NewAgentReq {
            agent: "claude".into(),
            project: Some(h.project.clone()),
            ..Default::default()
        };
        assert_eq!(h.check(&req, &[]), None, "the first sandbox makes it");
        let claim = h.starts("web");
        let used = |has_pane| HomeCheck {
            volume: "shop".into(),
            in_use: true,
            by: Some("web".into()),
            has_pane,
        };
        assert_eq!(h.check(&req, &[]), Some(used(false)));
        let mut store = Store::default();
        store.add(NewPane {
            sandbox: "web".into(),
            ..Default::default()
        });
        assert_eq!(h.check(&req, &store.panes), Some(used(true)));
        // It is said whatever was chosen, so the choice stays on the sheet.
        for home_volume in [HomeChoice::Copy, HomeChoice::Off] {
            let chosen = NewAgentReq {
                home_volume,
                ..req.clone()
            };
            assert_eq!(h.check(&chosen, &[]), Some(used(false)));
        }
        drop(claim);
        let free = h.check(&req, &[]).unwrap();
        assert_eq!((free.volume.as_str(), free.in_use), ("shop", false));
        let root = NewAgentReq {
            run_as_root: true,
            ..req
        };
        assert_eq!(h.check(&root, &[]), None);
    }

    #[test]
    fn a_sandbox_made_again_keeps_its_home_or_the_user_is_asked() {
        let h = host();
        drop(h.starts("web"));
        let (claim, volume) = h.again("web", HomeVolume::Auto).unwrap();
        assert_eq!(volume, "shop");
        assert!(claim.is_some(), "no other start gets it meanwhile");
        drop(claim);

        let other = h.starts("api");
        let e = h.again("web", HomeVolume::Auto).unwrap_err();
        let used = HomeInUse::of(&e).unwrap();
        assert_eq!(
            (used.volume.as_str(), used.by.as_deref()),
            ("shop", Some("api"))
        );
        let (_, volume) = h.again("web", HomeVolume::Copy).unwrap();
        assert_eq!(volume, "shop (copy 1)");
        assert_eq!(h.volumes.get("shop (copy 1)").unwrap().home_of, None);
        // A Retry goes on with that copy.
        assert_eq!(h.again("web", HomeVolume::Auto).unwrap().1, volume);
        drop(other);

        // An empty home stays one: the record of the old home is gone.
        drop(h.starts("db"));
        let _other = h.starts("job");
        assert_eq!(h.again("db", HomeVolume::Off).unwrap().1, "");
        assert!(recorded(&h.sandboxes.join("db")).is_none());
        assert_eq!(h.again("db", HomeVolume::Auto).unwrap().1, "");
    }

    #[test]
    fn a_request_saved_before_homes_still_loads() {
        let req = NewAgentReq {
            home_volume: HomeChoice::Copy,
            ..Default::default()
        };
        let mut old = serde_json::to_value(req).unwrap();
        assert_eq!(old["home_volume"], "copy");
        old.as_object_mut().unwrap().remove("home_volume");
        let old: NewAgentReq = serde_json::from_value(old).unwrap();
        assert_eq!(old.home_volume, HomeChoice::Auto);
    }
}
