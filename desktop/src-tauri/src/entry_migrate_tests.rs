use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

use serde_json::json;

use super::*;
use crate::entry_store::{layers, secret_account};
use crate::new_agent::{agent_env, EnvLayers, NewAgentReq};
use crate::settings_store::{settings_file, CustomKey};

/// A secret store whose next `fail_sets` writes fail, and that can list
/// its accounts.
#[derive(Default)]
struct TestStore {
    map: Mutex<BTreeMap<String, String>>,
    fail_sets: AtomicUsize,
}

impl TestStore {
    fn accounts(&self) -> Vec<String> {
        self.map.lock().unwrap().keys().cloned().collect()
    }
}

/// Decrement `n` unless it is 0; whether it was decremented (a
/// compare-exchange loop: `fetch_update` is deprecated in newer toolchains,
/// its replacement missing from the pinned one).
fn take_one(n: &std::sync::atomic::AtomicUsize) -> bool {
    let mut cur = n.load(Ordering::SeqCst);
    while cur > 0 {
        match n.compare_exchange(cur, cur - 1, Ordering::SeqCst, Ordering::SeqCst) {
            Ok(_) => return true,
            Err(now) => cur = now,
        }
    }
    false
}

impl SecretStore for TestStore {
    fn get(&self, key: &str) -> Result<Option<String>, String> {
        Ok(self.map.lock().unwrap().get(key).cloned())
    }
    fn set(&self, key: &str, value: &str) -> Result<(), String> {
        if take_one(&self.fail_sets) {
            return Err("the store is locked".into());
        }
        self.map
            .lock()
            .unwrap()
            .insert(key.to_string(), value.to_string());
        Ok(())
    }
    fn remove(&self, key: &str) -> Result<bool, String> {
        Ok(self.map.lock().unwrap().remove(key).is_some())
    }
    fn label(&self) -> &'static str {
        "test store"
    }
}

struct Fx {
    tmp: tempfile::TempDir,
    settings: SettingsStore,
    store: TestStore,
    sandboxes: SandboxEnvStore,
}

impl Fx {
    fn home(&self) -> &Path {
        self.tmp.path()
    }
    fn env_dir(&self) -> PathBuf {
        crate::persist::desktop_dir(self.home()).join(crate::env_vars::SANDBOX_ENV_DIR)
    }
    fn file(&self, sandbox: &str) -> PathBuf {
        self.env_dir().join(format!("{sandbox}.json"))
    }
    fn raw(&self, sandbox: &str) -> Vec<u8> {
        std::fs::read(self.file(sandbox)).unwrap()
    }
    fn migrate(&self) -> Result<MigrateReport, String> {
        migrate(self.home(), &self.settings, &self.store, &self.sandboxes)
    }
    fn marker(&self) -> PathBuf {
        crate::persist::desktop_dir(self.home()).join(MARKER_FILE)
    }
    fn journal(&self) -> PathBuf {
        crate::persist::desktop_dir(self.home()).join(JOURNAL_FILE)
    }
    /// A run that stops after `step` as a crash would.
    fn crash_after(&self, step: usize) {
        run(
            self.home(),
            &self.settings,
            &self.store,
            &self.sandboxes,
            step,
        )
        .unwrap();
        assert!(self.journal().exists());
        assert!(!self.marker().exists());
    }
}

/// App-wide plain `FOO`, app-wide secret `TOKEN`; sandbox `a` own plain
/// `BAR=1` and own secret `KEY`; `b` own secret `KEY` (another value); `c`
/// own plain `BAR=1` (pending).
fn fixture() -> Fx {
    let tmp = tempfile::tempdir().unwrap();
    let settings = SettingsStore::open(settings_file(tmp.path()));
    settings
        .update(&json!({ "env": { "vars": [
            { "name": "FOO", "value": "foo", "secret": false },
            { "name": "TOKEN", "value": null, "secret": true },
        ] } }))
        .unwrap();
    let store = TestStore::default();
    store.set("env:TOKEN", "app-token").unwrap();
    store.set("sandbox:a:KEY", "key-a").unwrap();
    store.set("sandbox:b:KEY", "key-b").unwrap();
    let sandboxes = SandboxEnvStore::for_home(tmp.path());
    let fx = Fx {
        tmp,
        settings,
        store,
        sandboxes,
    };
    std::fs::create_dir_all(fx.env_dir()).unwrap();
    let write = |name: &str, v: serde_json::Value| {
        std::fs::write(fx.file(name), serde_json::to_vec_pretty(&v).unwrap()).unwrap();
    };
    // A request as version 1 wrote it (no `picks`).
    let mut request = serde_json::to_value(NewAgentReq {
        agent: "claude".into(),
        ..Default::default()
    })
    .unwrap();
    request.as_object_mut().unwrap().remove("picks");
    write(
        "a",
        json!({ "version": 1, "changed_ms": 1000, "pending": false, "request": request, "vars": [
            { "name": "BAR", "value": "1", "secret": false },
            { "name": "KEY", "value": null, "secret": true },
        ] }),
    );
    write(
        "b",
        json!({ "version": 1, "vars": [
            { "name": "KEY", "value": null, "secret": true },
        ] }),
    );
    write(
        "c",
        json!({ "version": 1, "changed_ms": 5000, "pending": true, "vars": [
            { "name": "BAR", "value": "1", "secret": false },
        ] }),
    );
    fx
}

/// The layers the old app built for `sandbox`: `env.vars` (secrets from
/// `env:<NAME>`), then the v1 file's `vars` (secrets from
/// `sandbox:<sandbox>:<NAME>`).
fn old_layers(fx: &Fx, sandbox: &str) -> EnvLayers {
    let app = fx
        .settings
        .get()
        .env
        .vars
        .iter()
        .map(|v| {
            let value = if v.secret {
                fx.store.get(&format!("env:{}", v.name)).unwrap().unwrap()
            } else {
                v.value.clone().unwrap()
            };
            (v.name.clone(), value)
        })
        .collect();
    let raw: serde_json::Value = serde_json::from_slice(&fx.raw(sandbox)).unwrap();
    let vars: Vec<EnvEntry> = serde_json::from_value(raw["vars"].clone()).unwrap();
    let own = vars
        .iter()
        .map(|v| {
            let value = if v.secret {
                fx.store
                    .get(&format!("sandbox:{sandbox}:{}", v.name))
                    .unwrap()
                    .unwrap()
            } else {
                v.value.clone().unwrap()
            };
            (v.name.clone(), value)
        })
        .collect();
    EnvLayers {
        app,
        sandbox: own,
        own: Vec::new(),
    }
}

fn new_layers(fx: &Fx, sandbox: &str) -> EnvLayers {
    let picks = fx.sandboxes.load(sandbox).unwrap().picks;
    layers(&fx.settings, &fx.store, &picks).unwrap()
}

fn env_of(layers: &EnvLayers) -> HashMap<String, String> {
    let req = NewAgentReq {
        agent: "claude".into(),
        ..Default::default()
    };
    let host = |k: &str| match k {
        "TOKEN" => Some("host-token".to_string()),
        "ANTHROPIC_API_KEY" => Some("sk-host".to_string()),
        _ => None,
    };
    let custom = [CustomKey {
        name: "TOKEN".into(),
        ..Default::default()
    }];
    agent_env(&req, &host, &custom, layers).unwrap()
}

fn entry<'a>(list: &'a [Entry], name: &str) -> &'a Entry {
    list.iter()
        .find(|e| e.name == name)
        .unwrap_or_else(|| panic!("no entry {name} in {list:?}"))
}

#[test]
fn migration_keeps_every_sandboxs_env() {
    let fx = fixture();
    let before: Vec<_> = ["a", "b", "c"]
        .iter()
        .map(|s| env_of(&old_layers(&fx, s)))
        .collect();
    fx.migrate().unwrap();
    for (s, want) in ["a", "b", "c"].iter().zip(&before) {
        assert_eq!(&env_of(&new_layers(&fx, s)), want, "sandbox {s}");
    }
    // The values themselves, not only through agent_env.
    let a = env_of(&new_layers(&fx, "a"));
    assert_eq!(a["FOO"], "foo");
    assert_eq!(a["BAR"], "1");
    assert_eq!(a["KEY"], "key-a");
    assert_eq!(env_of(&new_layers(&fx, "b"))["KEY"], "key-b");
}

#[test]
fn app_vars_become_defaults() {
    let fx = fixture();
    let report = fx.migrate().unwrap();
    let s = fx.settings.get();
    assert!(s.env.vars.is_empty(), "env.vars removed");
    assert_eq!(s.version, 1);
    let foo = entry(&s.env.entries, "FOO");
    assert!(foo.default);
    assert_eq!(foo.variable, "FOO");
    assert_eq!(foo.value.as_deref(), Some("foo"));
    let token = entry(&s.secrets.entries, "TOKEN");
    assert!(token.default);
    assert_eq!(token.value, None);
    assert_eq!(
        fx.store.get(&secret_account(&token.id)).unwrap().as_deref(),
        Some("app-token")
    );
    // The value is nowhere in settings.json.
    let text = std::fs::read_to_string(settings_file(fx.home())).unwrap();
    assert!(!text.contains("app-token") && !text.contains("key-a"));
    assert_eq!(
        report,
        MigrateReport {
            env: 2,
            secrets: 3,
            sandboxes: 3,
            missing: 0,
            ..MigrateReport::default()
        }
    );
}

#[test]
fn own_vars_become_picked_entries() {
    let fx = fixture();
    fx.migrate().unwrap();
    let s = fx.settings.get();
    let bar = entry(&s.env.entries, "BAR");
    let key_a = entry(&s.secrets.entries, "KEY (a)");
    assert!(!bar.default && !key_a.default);
    let a = fx.sandboxes.load("a").unwrap();
    assert_eq!(a.version, 2);
    assert_eq!(a.picks.picked, vec![bar.id.clone(), key_a.id.clone()]);
    assert!(a.picks.excluded.is_empty());
    assert_eq!(a.request.as_ref().map(|r| r.agent.as_str()), Some("claude"));
    // Started at its last change; not pending.
    assert_eq!(a.applied_ms, 1000);
    assert!(!a.pending);
    // Nothing it uses changed after it started.
    let used = s
        .env
        .entries
        .iter()
        .chain(&s.secrets.entries)
        .filter(|e| e.default || a.picks.picked.contains(&e.id));
    for e in used {
        assert!(
            e.changed_ms <= 1000,
            "{} changed_ms {}",
            e.name,
            e.changed_ms
        );
    }
    let view = fx.sandboxes.view(&fx.settings, &fx.store, "a").unwrap();
    assert!(!view.changed_since_start && !view.pending);
    // `c` stays pending; `b` (no time recorded) gets one.
    let c = fx.sandboxes.load("c").unwrap();
    assert!(c.pending);
    assert_eq!(c.applied_ms, 5000);
    assert!(fx.sandboxes.load("b").unwrap().applied_ms > 0);
    // The v1 `vars` are gone from the files.
    let raw: serde_json::Value = serde_json::from_slice(&fx.raw("a")).unwrap();
    assert!(raw.get("vars").is_none());
    assert_eq!(
        fx.store.get(&secret_account(&key_a.id)).unwrap().as_deref(),
        Some("key-a")
    );
}

#[test]
fn equal_variable_and_value_share_one_entry() {
    let fx = fixture();
    fx.migrate().unwrap();
    let s = fx.settings.get();
    let bars: Vec<&Entry> = s
        .env
        .entries
        .iter()
        .filter(|e| e.variable == "BAR")
        .collect();
    assert_eq!(bars.len(), 1);
    assert_eq!(bars[0].name, "BAR");
    let id = &bars[0].id;
    assert!(fx.sandboxes.load("a").unwrap().picks.picked.contains(id));
    assert_eq!(
        fx.sandboxes.load("c").unwrap().picks.picked,
        vec![id.clone()]
    );
}

#[test]
fn different_values_get_sandbox_suffixed_names() {
    let fx = fixture();
    fx.migrate().unwrap();
    let s = fx.settings.get();
    let mut names: Vec<&str> = s
        .secrets
        .entries
        .iter()
        .filter(|e| e.variable == "KEY")
        .map(|e| e.name.as_str())
        .collect();
    names.sort();
    assert_eq!(names, ["KEY (a)", "KEY (b)"]);
    let key_b = entry(&s.secrets.entries, "KEY (b)");
    assert_eq!(
        fx.store.get(&secret_account(&key_b.id)).unwrap().as_deref(),
        Some("key-b")
    );
    assert_eq!(
        fx.sandboxes.load("b").unwrap().picks.picked,
        vec![key_b.id.clone()]
    );
}

#[test]
fn old_accounts_removed_after_success() {
    let fx = fixture();
    fx.migrate().unwrap();
    let accounts = fx.store.accounts();
    assert!(
        accounts.iter().all(|a| a.starts_with("secret:")),
        "{accounts:?}"
    );
    assert_eq!(accounts.len(), 3);
    assert!(fx.marker().exists());
}

/// Every piece of the old data is as it was, and nothing new is left.
fn assert_old_data_intact(fx: &Fx, raw: &[(String, Vec<u8>)]) {
    assert!(!fx.marker().exists(), "no marker after a failure");
    assert!(!fx.journal().exists(), "no journal after a complete undo");
    let s = fx.settings.get();
    let names: Vec<&str> = s.env.vars.iter().map(|v| v.name.as_str()).collect();
    assert_eq!(names, ["FOO", "TOKEN"]);
    assert!(s.env.entries.is_empty() && s.secrets.entries.is_empty());
    let on_disk = SettingsStore::open(settings_file(fx.home())).get();
    assert_eq!(on_disk.env.vars, s.env.vars);
    assert!(on_disk.env.entries.is_empty() && on_disk.secrets.entries.is_empty());
    for (name, bytes) in raw {
        assert_eq!(&fx.raw(name), bytes, "{name}.json changed");
    }
    assert_eq!(
        fx.store.accounts(),
        ["env:TOKEN", "sandbox:a:KEY", "sandbox:b:KEY"]
    );
}

fn raw_files(fx: &Fx) -> Vec<(String, Vec<u8>)> {
    ["a", "b", "c"]
        .iter()
        .map(|n| (n.to_string(), fx.raw(n)))
        .collect()
}

#[test]
fn marker_written_last() {
    let fx = fixture();
    let raw = raw_files(&fx);
    // `b.json` can't be rewritten (its temp file's name is taken by a
    // folder); `a.json` was rewritten before it and is put back.
    let blocker = fx
        .env_dir()
        .join(format!(".b.json.{}.tmp", std::process::id()));
    std::fs::create_dir(&blocker).unwrap();
    let err = fx.migrate().unwrap_err();
    assert!(err.contains("b.json"), "{err}");
    assert_old_data_intact(&fx, &raw);
    // Next launch it runs again.
    std::fs::remove_dir(&blocker).unwrap();
    fx.migrate().unwrap();
    assert!(fx.marker().exists());
}

#[test]
fn failed_migration_keeps_old_data_and_reruns() {
    let fx = fixture();
    let raw = raw_files(&fx);
    fx.store.fail_sets.store(1, Ordering::SeqCst);
    let err = fx.migrate().unwrap_err();
    assert!(err.contains("store is locked"), "{err}");
    assert!(err.contains("Nothing was changed"), "{err}");
    assert_old_data_intact(&fx, &raw);
    let before = env_of(&old_layers(&fx, "a"));
    let report = fx.migrate().unwrap();
    assert_eq!(report.sandboxes, 3);
    assert_eq!(env_of(&new_layers(&fx, "a")), before);
}

#[test]
fn a_taken_name_gets_a_number() {
    let fx = fixture();
    let mut env = fx.settings.get().env;
    env.entries.push(Entry {
        id: "0123456789abcdef".into(),
        name: "FOO".into(),
        variable: "FOO".into(),
        value: Some("x".into()),
        default: false,
        ..Default::default()
    });
    // An entry named FOO exists already: the migrated FOO gets another name.
    fx.settings
        .update(&json!({ "env": { "entries": env.entries } }))
        .unwrap();
    let report = fx.migrate().unwrap();
    // The user is told (the migration notice).
    assert_eq!(report.renamed, 1);
    assert!(report.not_default.is_empty());
    let s = fx.settings.get();
    let foos: Vec<&str> = s
        .env
        .entries
        .iter()
        .filter(|e| e.variable == "FOO")
        .map(|e| e.name.as_str())
        .collect();
    assert_eq!(foos, ["FOO", "FOO 2"]);
    assert!(entry(&s.env.entries, "FOO 2").default);
}

#[test]
fn a_default_added_by_hand_keeps_the_moved_one_off_and_says_so() {
    let fx = fixture();
    let mut env = fx.settings.get().env;
    env.entries.push(Entry {
        id: "0123456789abcdef".into(),
        name: "my-foo".into(),
        variable: "FOO".into(),
        value: Some("x".into()),
        default: true,
        ..Default::default()
    });
    fx.settings
        .update(&json!({ "env": { "entries": env.entries } }))
        .unwrap();
    let report = fx.migrate().unwrap();
    assert_eq!(report.not_default, ["FOO"]);
    assert_eq!(report.renamed, 0);
    let s = fx.settings.get();
    assert!(!entry(&s.env.entries, "FOO").default);
    assert!(entry(&s.env.entries, "my-foo").default);
}

#[test]
fn a_resume_skips_a_sandbox_file_deleted_since() {
    let fx = fixture();
    fx.crash_after(2);
    // Sandbox b was removed (its file with it) before the next launch.
    std::fs::remove_file(fx.file("b")).unwrap();
    fx.migrate().unwrap();
    assert!(fx.marker().exists());
    assert!(!fx.file("b").exists(), "no file is made for a gone sandbox");
    assert_eq!(fx.sandboxes.load("a").unwrap().version, 2);
}

#[test]
fn second_run_is_a_no_op() {
    let fx = fixture();
    fx.migrate().unwrap();
    let settings = std::fs::read(settings_file(fx.home())).unwrap();
    let files = raw_files(&fx);
    // An old-style file appearing later is left alone: the marker says done.
    std::fs::write(
        fx.file("d"),
        br#"{"version":1,"vars":[{"name":"X","value":"1","secret":false}]}"#,
    )
    .unwrap();
    assert_eq!(fx.migrate().unwrap(), MigrateReport::default());
    assert_eq!(std::fs::read(settings_file(fx.home())).unwrap(), settings);
    assert_eq!(raw_files(&fx), files);
    assert!(std::fs::read_to_string(fx.file("d"))
        .unwrap()
        .contains("vars"));
}

#[test]
fn a_secret_without_a_value_is_still_migrated() {
    let fx = fixture();
    fx.store.remove("env:TOKEN").unwrap();
    let report = fx.migrate().unwrap();
    assert_eq!(report.missing, 1);
    assert_eq!(report.secrets, 3);
    let s = fx.settings.get();
    let token = entry(&s.secrets.entries, "TOKEN");
    assert!(token.default);
    assert_eq!(fx.store.get(&secret_account(&token.id)).unwrap(), None);
    assert!(fx.marker().exists());
}

#[test]
fn nothing_to_migrate_writes_only_the_marker() {
    let tmp = tempfile::tempdir().unwrap();
    let settings = SettingsStore::open(settings_file(tmp.path()));
    let store = TestStore::default();
    let sandboxes = SandboxEnvStore::for_home(tmp.path());
    let report = migrate(tmp.path(), &settings, &store, &sandboxes).unwrap();
    assert_eq!(report, MigrateReport::default());
    assert!(crate::persist::desktop_dir(tmp.path())
        .join(MARKER_FILE)
        .exists());
    assert!(!settings_file(tmp.path()).exists());
}

/// The secret store holds a `secret:<id>` value for exactly the Secret
/// entries that have one, and no old account.
fn assert_no_orphans(fx: &Fx) {
    let s = fx.settings.get();
    let mut want: Vec<String> = s
        .secrets
        .entries
        .iter()
        .map(|e| secret_account(&e.id))
        .filter(|a| fx.store.get(a).unwrap().is_some())
        .collect();
    want.sort();
    assert_eq!(fx.store.accounts(), want);
    assert_eq!(want.len(), s.secrets.entries.len());
}

/// No ` 2` names, one entry per (store, Variable, value), each sandbox's
/// environment as before.
fn assert_clean_rerun(fx: &Fx, before: &[HashMap<String, String>]) {
    let s = fx.settings.get();
    let names: Vec<&str> = s
        .env
        .entries
        .iter()
        .chain(&s.secrets.entries)
        .map(|e| e.name.as_str())
        .collect();
    let mut sorted = names.clone();
    sorted.sort();
    assert_eq!(sorted, ["BAR", "FOO", "KEY (a)", "KEY (b)", "TOKEN"]);
    assert_no_orphans(fx);
    for (sandbox, want) in ["a", "b", "c"].iter().zip(before) {
        assert_eq!(&env_of(&new_layers(fx, sandbox)), want, "sandbox {sandbox}");
    }
    assert!(fx.marker().exists());
    assert!(!fx.journal().exists());
}

fn envs_before(fx: &Fx) -> Vec<HashMap<String, String>> {
    ["a", "b", "c"]
        .iter()
        .map(|s| env_of(&old_layers(fx, s)))
        .collect()
}

#[test]
fn a_stop_after_the_values_leaves_no_orphaned_values() {
    let fx = fixture();
    let before = envs_before(&fx);
    fx.crash_after(1);
    assert!(fx.store.accounts().iter().any(|a| a.starts_with("secret:")));
    let report = fx.migrate().unwrap();
    assert_eq!(report.secrets, 3);
    assert_clean_rerun(&fx, &before);
}

#[test]
fn a_stop_after_settings_is_finished_without_duplicates() {
    let fx = fixture();
    let before = envs_before(&fx);
    fx.crash_after(2);
    assert!(fx.settings.get().env.vars.is_empty());
    let report = fx.migrate().unwrap();
    assert_eq!(
        report,
        MigrateReport {
            env: 2,
            secrets: 3,
            sandboxes: 3,
            missing: 0,
            ..MigrateReport::default()
        }
    );
    assert_clean_rerun(&fx, &before);
    let a = fx.sandboxes.load("a").unwrap();
    assert_eq!((a.version, a.applied_ms, a.pending), (2, 1000, false));
    assert!(fx.sandboxes.load("c").unwrap().pending);
}

#[test]
fn a_stop_after_the_files_deletes_the_old_accounts_next_run() {
    let fx = fixture();
    let before = envs_before(&fx);
    fx.crash_after(3);
    assert!(fx.store.accounts().contains(&"env:TOKEN".to_string()));
    fx.migrate().unwrap();
    assert_clean_rerun(&fx, &before);
}

#[test]
fn a_half_finished_undo_is_finished_next_launch() {
    let fx = fixture();
    let before = envs_before(&fx);
    // Settings written, two files rewritten, then the undo stopped (as a
    // failed put-back would): a.json is version 2, b.json version 1.
    fx.crash_after(2);
    let journal: Journal = serde_json::from_slice(&std::fs::read(fx.journal()).unwrap()).unwrap();
    let a = &journal.files[0];
    let mut file = fx.sandboxes.load("a").unwrap();
    file.picks.picked = a.picked.clone();
    file.applied_ms = a.applied_ms;
    fx.sandboxes.write_v2("a", &file).unwrap();
    fx.migrate().unwrap();
    assert_clean_rerun(&fx, &before);
}
