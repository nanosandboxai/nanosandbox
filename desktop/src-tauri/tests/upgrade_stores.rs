//! The desktop app opens what an earlier release left in
//! `$NANOSB_HOME/desktop`: `fixtures/v0.4.0-rc5` was written by the code of
//! that release (its settings, workspace, recent projects, secret store,
//! Environment, Secrets, Skills and MCP stores, and one sandbox's choices of
//! them). Never write it again with newer code; add a folder for a newer
//! release. The secrets in it are made up, so its key is no secret either.
//!
//! No VM: the rest of an upgrade is `crates/client/tests/upgrade_live.rs`.

use std::path::{Path, PathBuf};

use nanosb_desktop::entry_store::{secret_account, Entry};
use nanosb_desktop::keys::SecretStore;
use nanosb_desktop::settings_store::{settings_file, SettingsStore};
use nanosb_desktop::store::Layout;
use nanosb_desktop::vault::VaultStore;
use nanosb_desktop::{
    env_vars, mcp_store, persist, recent, sandbox_mcp, sandbox_skills, skill_store,
};

const SANDBOX: &str = "claude-1a2b";

/// A copy of the home that rc5 left: opening a store may write to it.
struct Home(tempfile::TempDir);

impl Home {
    fn rc5() -> Self {
        fn copy(from: &Path, to: &Path) {
            std::fs::create_dir_all(to).unwrap();
            for entry in std::fs::read_dir(from).unwrap() {
                let entry = entry.unwrap();
                let to = to.join(entry.file_name());
                if entry.file_type().unwrap().is_dir() {
                    copy(&entry.path(), &to);
                } else {
                    std::fs::copy(entry.path(), to).unwrap();
                }
            }
        }
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
        let home = tempfile::tempdir().unwrap();
        copy(&fixtures.join("v0.4.0-rc5"), home.path());
        Self(home)
    }

    fn path(&self) -> &Path {
        self.0.path()
    }

    fn desktop(&self) -> PathBuf {
        persist::desktop_dir(self.path())
    }

    fn settings(&self) -> SettingsStore {
        let settings = SettingsStore::open(settings_file(self.path()));
        let view = settings.view();
        assert!(view.notices.is_empty(), "{:?}", view.notices);
        settings
    }
}

fn only<T>(mut entries: Vec<T>) -> T {
    assert_eq!(entries.len(), 1);
    entries.remove(0)
}

#[test]
fn the_settings_are_read() {
    let settings = Home::rc5().settings().get();
    let settings = serde_json::to_value(settings).unwrap();
    assert_eq!(settings["defaults"]["agent"], "codex");
    assert_eq!(settings["defaults"]["cpus"], 3);
    assert_eq!(settings["defaults"]["memory_mb"], 3072);
    assert_eq!(settings["appearance"]["theme"], "dark");
    assert_eq!(settings["updates"]["auto_check"], false);
}

#[test]
fn the_workspace_is_read_with_its_clone() {
    let home = Home::rc5();
    let loaded = persist::load_workspace(home.path());
    assert!(loaded.warning.is_none(), "{:?}", loaded.warning);
    let ws = loaded.workspace;
    assert_eq!((ws.layout, ws.drawer_width), (Layout::Grid, Some(400)));
    let pane = only(ws.panes);
    assert_eq!(pane.sandbox, SANDBOX);
    let mount = pane.project_clone.expect("its clone").to_mount();
    assert_eq!(mount.source_path, Path::new("/home/user/shop"));
    let clone = "/home/user/.nanosandbox/clones/0123456789abcdef/1a2b3c4d";
    assert_eq!(mount.worktree_base.as_deref(), Some(Path::new(clone)));
    let recent = only(recent::read(&home.desktop().join(persist::RECENT_FILE)));
    assert_eq!(recent.path, "/home/user/shop");
}

#[test]
fn the_secret_store_opens_and_keeps_its_values() {
    let home = Home::rc5();
    let settings = home.settings().get();
    let vault = VaultStore::for_home(home.path());
    assert_eq!(vault.problem(), None);
    let value = |account: &str| vault.get(account).unwrap();
    let is = |account: &str, want: &str| assert_eq!(value(account).as_deref(), Some(want));
    is("ANTHROPIC_API_KEY", "not-a-real-key");
    let secret: Entry = only(settings.secrets.entries.clone());
    assert_eq!(secret.variable, "DEPLOY_TOKEN");
    is(&secret_account(&secret.id), "not-a-real-token");
    let mcp = only(settings.mcp.entries.clone());
    let item = only(mcp.transport.items().to_vec());
    let account = mcp_store::secret_account(&item.secret_id.unwrap());
    is(&account, "not-a-real-header");
    // And a write of this version keeps the others.
    vault.set("OPENAI_API_KEY", "not-one-either").unwrap();
    is("ANTHROPIC_API_KEY", "not-a-real-key");
}

#[test]
fn a_sandboxs_choices_still_name_the_stores_entries() {
    let home = Home::rc5();
    let settings = home.settings();
    let env = only(settings.get().env.entries);
    assert_eq!((env.variable.as_str(), env.default), ("APP_REGION", true));

    let file = home.desktop().join(env_vars::SANDBOX_ENV_DIR);
    let file = std::fs::read(file.join(format!("{SANDBOX}.json"))).unwrap();
    let choices: env_vars::SandboxEnvFile = serde_json::from_slice(&file).unwrap();
    let secret = only(settings.get().secrets.entries);
    assert!(choices.picks.picked.contains(&secret.id));

    let skill = only(skill_store::list(&settings));
    let text = skill_store::content(home.path(), &skill.id).unwrap();
    assert_eq!(text.name, "house-style");
    let record = sandbox_skills::load(home.path(), SANDBOX).unwrap().unwrap();
    assert!(record.picks.picked.contains(&skill.id));

    let mcp = only(mcp_store::list(&settings));
    let record = sandbox_mcp::load(home.path(), SANDBOX).unwrap().unwrap();
    assert!(record.picks.picked.contains(&mcp.id));
    assert_eq!(record.written, ["tracker"]);
}
