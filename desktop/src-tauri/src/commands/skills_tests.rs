use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use sandbox::AgentsRegistryClient;

use super::*;
use crate::skill_store::{self, SkillInput, SkillSource};

const HOUR_MS: u64 = 3_600_000;
const MIN_MS: u64 = 60_000;
pub(crate) const NOW: u64 = 1_000 * HOUR_MS;

pub(crate) type Routes = Arc<Mutex<Vec<(String, String)>>>;

/// Serve `routes` (path -> body, changeable while it runs) on localhost;
/// 404 for anything else.
pub(crate) fn serve(routes: Routes) -> String {
    serve_counted(routes, Arc::new(AtomicUsize::new(0)))
}

/// [`serve`], counting requests for the catalog lists in `hits`.
fn serve_counted(routes: Routes, hits: Arc<AtomicUsize>) -> String {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let mut buf = [0u8; 4096];
            let n = stream.read(&mut buf).unwrap_or(0);
            let req = String::from_utf8_lossy(&buf[..n]);
            let path = req.split_whitespace().nth(1).unwrap_or("").to_string();
            if path.ends_with("other.json") || path.ends_with("public.json") {
                hits.fetch_add(1, Ordering::SeqCst);
            }
            let found = routes
                .lock()
                .unwrap()
                .iter()
                .find(|(p, _)| *p == path)
                .map(|(_, b)| b.clone());
            let (status, body) = match found {
                Some(b) => ("200 OK", b),
                None => ("404 Not Found", String::new()),
            };
            let _ = write!(
                stream,
                "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
        }
    });
    base
}

/// A URL nothing listens on (the connection is refused).
pub(crate) fn dead_url() -> String {
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", l.local_addr().unwrap());
    drop(l);
    url
}

fn md(name: &str, body: &str) -> String {
    format!("---\nname: {name}\ndescription: {name} skill\n---\n\n{body}\n")
}

/// The hosted nanosandbox catalog with `names` (each at `skills/<n>.md`,
/// served unless `missing`), no public catalog.
pub(crate) fn routes(names: &[&str], missing: &[&str]) -> Routes {
    let catalog: Vec<String> = names
        .iter()
        .map(|n| format!(r#"{{"name":"{n}","description":"{n} skill","path":"skills/{n}.md"}}"#))
        .collect();
    let mut r = vec![
        ("/local.json".to_string(), "[]".to_string()),
        (
            "/public.json".to_string(),
            format!("[{}]", catalog.join(",")),
        ),
    ];
    for n in names.iter().filter(|n| !missing.contains(n)) {
        r.push((format!("/skills/{n}.md"), md(n, &format!("# {n}\n\nv1"))));
    }
    Arc::new(Mutex::new(r))
}

pub(crate) fn client(base: &str) -> AgentsRegistryClient {
    AgentsRegistryClient::online_only().with_catalog_urls(
        &format!("{base}/public.json"),
        &format!("{base}/local.json"),
        base,
    )
}

pub(crate) fn settings_in(dir: &Path) -> SettingsStore {
    SettingsStore::open(crate::settings_store::settings_file(dir))
}

fn catalog_item(name: &str) -> AddSkill {
    AddSkill::Catalog {
        name: name.into(),
        source: None,
    }
}

#[test]
fn add_many_partial_failure() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let settings = settings_in(home);
    let base = serve(routes(&["alpha", "beta", "broken"], &["broken"]));
    let c = client(&base);
    let out = add(
        &settings,
        home,
        &c,
        vec![
            catalog_item("alpha"),
            catalog_item("nope"),
            catalog_item("beta"),
            catalog_item("broken"),
        ],
        NOW,
    );
    assert_eq!(out.len(), 4);
    let keys: Vec<&str> = out.iter().map(|r| r.key.as_str()).collect();
    assert_eq!(
        keys,
        [
            "catalog:alpha",
            "catalog:nope",
            "catalog:beta",
            "catalog:broken"
        ]
    );
    let alpha = out[0].ok.as_ref().expect("alpha added");
    assert!(out[0].added);
    assert!(!out[1].added);
    assert_eq!(alpha.name, "alpha");
    assert_eq!(
        alpha.source,
        SkillSource::Catalog {
            catalog: "public".into(),
            url: None
        }
    );
    assert_eq!(out[1].error.as_deref(), Some("Not in the catalog: nope"));
    assert!(out[1].ok.is_none());
    assert!(out[2].ok.is_some(), "{:?}", out[2]);
    assert!(out[3].ok.is_none());
    assert!(
        out[3].error.as_deref().unwrap().contains("broken"),
        "{:?}",
        out[3]
    );
    let names: Vec<String> = skill_store::list(&settings)
        .into_iter()
        .map(|e| e.name)
        .collect();
    assert_eq!(names, ["alpha", "beta"]);
    let stored = skill_store::content(home, &alpha.id).unwrap();
    assert!(stored.content.contains("v1"));

    // Adding again: the same catalog skill is fine (the existing entry); a
    // custom skill of that name is not; an installed id just comes back.
    let custom = skill_store::save(
        &settings,
        home,
        SkillInput {
            name: "nope".into(),
            body: "mine".into(),
            ..Default::default()
        },
    )
    .unwrap();
    let base = serve(routes(&["alpha", "nope"], &[]));
    let c = client(&base);
    let out = add(
        &settings,
        home,
        &c,
        vec![
            catalog_item("alpha"),
            catalog_item("nope"),
            AddSkill::Installed {
                id: custom.id.clone(),
            },
            AddSkill::Installed {
                id: "0123456789abcdef".into(),
            },
        ],
        // The cache from the first call is fresh: it is used.
        NOW + HOUR_MS,
    );
    assert_eq!(out[0].ok.as_ref().map(|e| &e.id), Some(&alpha.id));
    // Nothing was added: no settings broadcast for this call.
    assert!(out.iter().all(|r| !r.added), "{out:?}");
    assert_eq!(out[1].error.as_deref(), Some("Already installed: nope"));
    assert_eq!(out[2].key, format!("installed:{}", custom.id));
    assert_eq!(out[2].ok.as_ref().map(|e| &e.id), Some(&custom.id));
    assert!(out[3].error.is_some());
    assert_eq!(skill_store::list(&settings).len(), 3);
}

#[test]
fn catalog_cache_used_when_fresh() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let settings = settings_in(home);
    let base = serve(routes(&["alpha", "beta"], &[]));
    let first = catalog(&settings, home, &client(&base), false, NOW);
    assert!(!first.offline);
    assert_eq!(first.fetched_ms, NOW);
    let names: Vec<&str> = first.items.iter().map(|i| i.name.as_str()).collect();
    assert_eq!(names, ["alpha", "beta"]);
    assert_eq!(first.items[0].source_id, "public");
    assert_eq!(first.items[0].source_name, "Public");
    assert!(catalog_file(home).is_file());

    // A fresh cache is used as is: the catalog is not fetched again.
    let other = serve(routes(&["gamma"], &[]));
    let again = catalog(&settings, home, &client(&other), false, NOW + 23 * HOUR_MS);
    assert!(!again.offline);
    assert_eq!(again.fetched_ms, NOW);
    assert_eq!(again.items.len(), 2);

    // Stale after 24 h: fetched again.
    let later = catalog(&settings, home, &client(&other), false, NOW + 25 * HOUR_MS);
    assert!(!later.offline);
    assert_eq!(later.fetched_ms, NOW + 25 * HOUR_MS);
    assert_eq!(later.items.len(), 1);
    assert_eq!(later.items[0].name, "gamma");

    // Refresh fetches even a fresh cache.
    let refreshed = catalog(&settings, home, &client(&base), true, NOW + 26 * HOUR_MS);
    assert_eq!(refreshed.items.len(), 2);
}

#[test]
fn catalog_offline_returns_cache_flag() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let settings = settings_in(home);
    let dead = dead_url();

    // No cache and no network: what could be read, flagged offline.
    let none = catalog(&settings, home, &client(&dead), false, NOW);
    assert!(none.offline);
    assert!(none.items.is_empty());
    assert_eq!(none.fetched_ms, 0);
    // A catalog add then says the catalog can't be reached.
    let out = add(
        &settings,
        home,
        &client(&dead),
        vec![catalog_item("alpha")],
        NOW,
    );
    assert_eq!(
        out[0].error.as_deref(),
        Some("Catalog unavailable — try again when online")
    );

    let base = serve(routes(&["alpha"], &[]));
    catalog(&settings, home, &client(&base), true, NOW);
    // Refresh while offline: the cached list, with its date.
    let off = catalog(&settings, home, &client(&dead), true, NOW + HOUR_MS);
    assert!(off.offline);
    assert_eq!(off.fetched_ms, NOW);
    assert_eq!(off.items.len(), 1);
    // Stale and offline: the same.
    let stale = catalog(&settings, home, &client(&dead), false, NOW + 30 * HOUR_MS);
    assert!(stale.offline);
    assert_eq!(stale.fetched_ms, NOW);

    // Installed skills show as installed, even offline.
    let out = add(
        &settings,
        home,
        &client(&base),
        vec![catalog_item("alpha")],
        NOW,
    );
    let id = out[0].ok.as_ref().unwrap().id.clone();
    let off = catalog(&settings, home, &client(&dead), true, NOW + HOUR_MS);
    assert_eq!(off.items[0].installed_id.as_deref(), Some(id.as_str()));
}

#[test]
fn import_scan_folder_lists_each_skill() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let settings = settings_in(&home);
    let root = dir.path().join("pack");
    let put = |rel: &str, text: &str| {
        let p = root.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    };
    put("SKILL.md", &md("pack-root", "root"));
    put("a/SKILL.md", &md("alpha", "a"));
    put("a/helper.py", "print('ignored')");
    put("b/SKILL.md", "# No frontmatter\n\nb body");
    put("c/notes.md", "not a skill");
    put("d/SKILL.md", &md("Bad Name", "d"));
    put("e/SKILL.md", "---\nname: [unclosed\n");

    let found = import_scan(&settings, &root).unwrap();
    let got: Vec<(String, String, bool)> = found
        .iter()
        .map(|c| {
            (
                c.path
                    .strip_prefix(&root.display().to_string())
                    .unwrap()
                    .replace(std::path::MAIN_SEPARATOR, "/"),
                c.name.clone(),
                c.error.is_none(),
            )
        })
        .collect();
    assert_eq!(
        got,
        [
            ("/SKILL.md".to_string(), "pack-root".to_string(), true),
            ("/a/SKILL.md".to_string(), "alpha".to_string(), true),
            ("/b/SKILL.md".to_string(), "b".to_string(), true),
            ("/d/SKILL.md".to_string(), "Bad Name".to_string(), false),
            ("/e/SKILL.md".to_string(), "e".to_string(), false),
        ]
    );
    assert!(found[3].error.as_deref().unwrap().starts_with("Name: "));

    // One file is a candidate too.
    let one = import_scan(&settings, &root.join("a/SKILL.md")).unwrap();
    assert_eq!(one.len(), 1);
    assert_eq!(one[0].name, "alpha");

    // Importing adds it; a second scan names it as installed.
    let c = client(&dead_url());
    let out = add(
        &settings,
        &home,
        &c,
        vec![AddSkill::File {
            path: found[1].path.clone(),
        }],
        NOW,
    );
    let e = out[0].ok.as_ref().expect("imported");
    assert_eq!(e.name, "alpha");
    assert_eq!(
        e.source,
        SkillSource::Imported {
            from: found[1].path.clone()
        }
    );
    let again = import_scan(&settings, &root.join("a")).unwrap();
    assert_eq!(again[0].error.as_deref(), Some("Already installed: alpha"));

    // A path that does not exist is an error.
    assert!(import_scan(&settings, &root.join("missing")).is_err());
}

#[test]
fn update_available_when_hash_differs() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let settings = settings_in(home);
    let r = routes(&["alpha", "beta"], &[]);
    let base = serve(r.clone());
    let c = client(&base);
    let out = add(&settings, home, &c, vec![catalog_item("alpha")], NOW);
    let installed = out[0].ok.clone().unwrap();

    let list = catalog(&settings, home, &c, true, NOW);
    let alpha = list.items.iter().find(|i| i.name == "alpha").unwrap();
    assert_eq!(alpha.installed_id.as_deref(), Some(installed.id.as_str()));
    assert!(!alpha.update_available);

    // The catalog's content changes.
    for (p, b) in r.lock().unwrap().iter_mut() {
        if p == "/skills/alpha.md" {
            *b = md("alpha", "# alpha\n\nv2");
        }
    }
    // Not checked without a refresh.
    let list = catalog(&settings, home, &c, false, NOW + HOUR_MS);
    assert!(!list.items[0].update_available);
    // A refresh finds it, and later lists remember it.
    let list = catalog(&settings, home, &c, true, NOW + HOUR_MS);
    assert!(list.items[0].update_available);
    assert!(!list.items[1].update_available);
    let list = catalog(&settings, home, &c, false, NOW + 2 * HOUR_MS);
    assert!(list.items[0].update_available);

    // The preview shows the new content and stores nothing.
    let preview = update_preview(&settings, home, &c, &installed.id, NOW + 2 * HOUR_MS).unwrap();
    assert!(preview.body.contains("v2"));
    assert!(preview.body.starts_with("---\n") && preview.body.contains("alpha"));
    assert_ne!(preview.content_hash, installed.content_hash);
    let before = skill_store::content(home, &installed.id).unwrap();
    assert!(!before.content.contains("v2"));
    assert_eq!(
        skill_store::list(&settings)[0].content_hash,
        installed.content_hash
    );

    // Update replaces the content and keeps the id; no more offer.
    let updated = update(&settings, home, &c, &installed.id, NOW + 2 * HOUR_MS).unwrap();
    assert_eq!(updated.id, installed.id);
    assert_ne!(updated.content_hash, installed.content_hash);
    assert!(matches!(updated.source, SkillSource::Catalog { .. }));
    let stored = skill_store::content(home, &installed.id).unwrap();
    assert!(stored.content.contains("v2"));
    let list = catalog(&settings, home, &c, false, NOW + 2 * HOUR_MS);
    assert!(!list.items[0].update_available);

    // A custom skill has no update.
    let custom = skill_store::save(
        &settings,
        home,
        SkillInput {
            name: "mine".into(),
            body: "x".into(),
            ..Default::default()
        },
    )
    .unwrap();
    let err = update(&settings, home, &c, &custom.id, NOW).unwrap_err();
    assert_eq!(err.message, "mine is not from a catalog");
    let err = update_preview(&settings, home, &c, &custom.id, NOW).unwrap_err();
    assert_eq!(err.message, "mine is not from a catalog");
}

#[test]
fn detail_and_delete() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let settings = settings_in(home);
    let e = skill_store::save(
        &settings,
        home,
        SkillInput {
            name: "mine".into(),
            description: "d".into(),
            when_to_use: "always".into(),
            allowed_tools: vec!["Bash".into()],
            paths: vec!["src/**".into()],
            body: "# Body".into(),
            ..Default::default()
        },
    )
    .unwrap();
    let d = detail(&settings, home, &e.id).unwrap();
    assert_eq!(d.entry, e);
    assert_eq!(d.body.trim(), "# Body");
    assert_eq!(d.when_to_use, "always");
    assert_eq!(d.allowed_tools, ["Bash"]);
    assert_eq!(d.paths, ["src/**"]);
    let res = delete(&settings, home, &e.id).unwrap();
    assert!(res.sandboxes_updated.is_empty());
    assert!(detail(&settings, home, &e.id).is_err());
}

/// Deleting a skill drops it from the sandboxes that pick or exclude it
/// and names them; `usage` names who uses it before (the confirm's count).
#[test]
fn delete_names_the_sandboxes_it_drops_from() {
    use crate::entry_store::EntryPicks;
    use crate::sandbox_skills::{self, SandboxSkills};
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let settings = settings_in(home);
    let input = |name: &str, default: bool| SkillInput {
        name: name.into(),
        description: "d".into(),
        body: "# Body".into(),
        default,
        ..Default::default()
    };
    let tdd = skill_store::save(&settings, home, input("tdd", false)).unwrap();
    let review = skill_store::save(&settings, home, input("review", true)).unwrap();
    let with = |picked: &[&str], excluded: &[&str]| SandboxSkills {
        picks: EntryPicks {
            picked: picked.iter().map(|s| s.to_string()).collect(),
            excluded: excluded.iter().map(|s| s.to_string()).collect(),
        },
        ..SandboxSkills::default()
    };
    sandbox_skills::save(home, "a", &with(&[&tdd.id], &[])).unwrap();
    sandbox_skills::save(home, "b", &with(&[], &[&review.id])).unwrap();
    sandbox_skills::save(home, "c", &with(&[], &[])).unwrap();

    assert_eq!(usage(&settings, home, &tdd.id).unwrap(), ["a"]);
    assert_eq!(usage(&settings, home, &review.id).unwrap(), ["a", "c"]);
    assert!(usage(&settings, home, "nope").is_err());

    assert_eq!(
        delete(&settings, home, &tdd.id).unwrap().sandboxes_updated,
        ["a"]
    );
    // A default only `b` excludes: `c` uses it but has nothing to drop.
    assert_eq!(
        delete(&settings, home, &review.id)
            .unwrap()
            .sandboxes_updated,
        ["b"]
    );
    for name in ["a", "b", "c"] {
        let f = sandbox_skills::load(home, name).unwrap().unwrap();
        assert_eq!(f.picks, EntryPicks::default(), "{name}");
    }
}

/// The public catalog with `local` (skills by path), and `/other.json`
/// with `other` (metadata only) for [`add_other`].
fn two_catalogs(local: &[&str], other: &[&str]) -> Routes {
    let r = routes(local, &[]);
    let items: Vec<String> = other
        .iter()
        .map(|n| {
            format!(r#"{{"name":"{n}","description":"p","sourceUrl":"https://example.test/{n}"}}"#)
        })
        .collect();
    set(&r, "/other.json", Some(format!("[{}]", items.join(","))));
    r
}

/// The custom catalog "Other" at `{base}/other.json` (stored, not
/// fetched); its id.
fn add_other(settings: &SettingsStore, base: &str) -> String {
    skill_store::put_catalog(settings, None, "Other", &format!("{base}/other.json"), None)
        .unwrap()
        .id
}

/// Serve `body` at `path` (`None`: 404).
pub(crate) fn set(r: &Routes, path: &str, body: Option<String>) {
    let mut r = r.lock().unwrap();
    r.retain(|(p, _)| p != path);
    if let Some(b) = body {
        r.push((path.to_string(), b));
    }
}

fn names(list: &CatalogList) -> Vec<(String, String)> {
    list.items
        .iter()
        .map(|i| (i.name.clone(), i.source_id.clone()))
        .collect()
}

#[test]
fn catalog_partial_failure_merges_cached_items() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let settings = settings_in(home);
    let r = two_catalogs(&["alpha"], &["pub-one"]);
    let base = serve(r.clone());
    let c = client(&base);
    let other = add_other(&settings, &base);
    let first = catalog(&settings, home, &c, false, NOW);
    assert!(!first.offline);

    // The other catalog fails; the public one has a new skill.
    set(&r, "/other.json", None);
    let local = r#"[{"name":"alpha","description":"a","path":"skills/alpha.md"},
        {"name":"beta","description":"b","path":"skills/beta.md"}]"#;
    set(&r, "/public.json", Some(local.to_string()));
    let merged = catalog(&settings, home, &c, true, NOW + HOUR_MS);
    assert!(merged.offline);
    assert_eq!(
        names(&merged),
        [
            ("alpha".to_string(), "public".to_string()),
            ("beta".to_string(), "public".to_string()),
            ("pub-one".to_string(), other.clone()),
        ]
    );
    // The merge is cached: within the backoff it comes back as is.
    let again = catalog(&settings, home, &c, false, NOW + HOUR_MS + MIN_MS);
    assert!(again.offline);
    assert_eq!(names(&again), names(&merged));

    // Both answer again: fresh, not offline.
    set(&r, "/other.json", Some("[]".to_string()));
    let ok = catalog(&settings, home, &c, true, NOW + 2 * HOUR_MS);
    assert!(!ok.offline);
    assert_eq!(ok.fetched_ms, NOW + 2 * HOUR_MS);
    assert_eq!(ok.items.len(), 2);
}

#[test]
fn catalog_failure_backs_off_unless_refresh() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let settings = settings_in(home);
    let r = two_catalogs(&["alpha"], &[]);
    set(&r, "/other.json", None);
    let hits = Arc::new(AtomicUsize::new(0));
    let base = serve_counted(r.clone(), hits.clone());
    let c = client(&base);
    add_other(&settings, &base);
    let n = || hits.load(Ordering::SeqCst);

    let first = catalog(&settings, home, &c, false, NOW);
    assert!(first.offline);
    assert_eq!(n(), 2);
    // Within the backoff: no fetch for a list, an add or an update.
    let list = catalog(&settings, home, &c, false, NOW + 5 * MIN_MS);
    assert!(list.offline);
    assert_eq!(list.items.len(), 1);
    let out = add(
        &settings,
        home,
        &c,
        vec![catalog_item("alpha")],
        NOW + 6 * MIN_MS,
    );
    let id = out[0].ok.as_ref().expect("added from the cache").id.clone();
    update(&settings, home, &c, &id, NOW + 7 * MIN_MS).unwrap();
    assert_eq!(n(), 2);
    // Refresh always tries.
    catalog(&settings, home, &c, true, NOW + 8 * MIN_MS);
    assert_eq!(n(), 4);
    // After the backoff a plain list tries again.
    catalog(&settings, home, &c, false, NOW + 8 * MIN_MS + 9 * MIN_MS);
    assert_eq!(n(), 4);
    catalog(&settings, home, &c, false, NOW + 8 * MIN_MS + 11 * MIN_MS);
    // Only the failed catalog: the other one is fresh.
    assert_eq!(n(), 5);
}

// ── Catalog sources ───────────────────────────────────────────────────────

fn source_input(name: &str, url: String) -> CatalogSourceInput {
    CatalogSourceInput {
        id: None,
        name: name.into(),
        url,
        base_url: None,
    }
}

/// `names` as a Nanosandbox-shape list at `path` (skills under
/// `/<dir>/skills/<n>.md`, where `<dir>` is `path`'s folder).
fn put_custom(r: &Routes, path: &str, names: &[&str]) {
    let dir = &path[..path.rfind('/').unwrap()];
    let items: Vec<String> = names
        .iter()
        .map(|n| format!(r#"{{"name":"{n}","description":"custom {n}","path":"skills/{n}.md"}}"#))
        .collect();
    set(r, path, Some(format!("[{}]", items.join(","))));
    for n in names {
        set(
            r,
            &format!("{dir}/skills/{n}.md"),
            Some(md(n, &format!("# {n}\n\ncustom"))),
        );
    }
}

fn ids(list: &[CatalogSourceEntry]) -> Vec<String> {
    list.iter().map(|s| s.id.clone()).collect()
}

#[test]
fn builtin_public_switches_off_removes_and_comes_back() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let settings = settings_in(home);
    let c = client(&dead_url());
    // Only Public: the runtime's nanosandbox source is not offered.
    let list = catalogs(&settings, home, &c);
    assert_eq!(ids(&list), ["public"]);
    assert_eq!(list[0].name, "Public");
    assert!(list[0].builtin && list[0].enabled);
    assert!(list[0].count.is_none() && list[0].fetched_ms == 0);

    // Not editable.
    let err = catalog_save(
        &settings,
        home,
        &c,
        CatalogSourceInput {
            id: Some("public".into()),
            ..source_input("Mine", "https://example.invalid/x.json".into())
        },
        NOW,
    )
    .unwrap_err();
    assert_eq!(err.code, ApiErrorCode::Conflict);
    // Its name is taken (any case).
    let err = catalog_save(
        &settings,
        home,
        &c,
        source_input("PUBLIC", "https://example.invalid/x.json".into()),
        NOW,
    )
    .unwrap_err();
    assert_eq!(err.message, "Name: A catalog named PUBLIC exists");

    // Switched off: still listed, stored as an override only.
    let off = catalog_set_enabled(&settings, home, &c, "public", false).unwrap();
    assert!(!off.enabled && off.builtin);
    let list = catalogs(&settings, home, &c);
    assert_eq!(ids(&list), ["public"]);
    assert!(!list[0].enabled);
    let stored = settings.get().skills.catalogs;
    assert_eq!(stored.len(), 1);
    assert!(stored[0].builtin && !stored[0].enabled && !stored[0].removed);
    assert!(catalog_set_enabled(&settings, home, &c, "nope", true).is_err());
    // A generic settings patch can't change them.
    let err = crate::settings_store::generic_patch(
        &settings.get(),
        &serde_json::json!({ "skills": { "catalogs": [] } }),
    )
    .unwrap_err();
    assert_eq!(err.code, ApiErrorCode::Conflict);

    // Removed: no longer listed, kept as a removed mark.
    catalog_delete(&settings, home, "public").unwrap();
    assert!(catalogs(&settings, home, &c).is_empty());
    let stored = settings.get().skills.catalogs;
    assert_eq!(stored.len(), 1);
    assert!(stored[0].builtin && stored[0].removed);

    // Adding a catalog with its URL lists it again (no fetch: the URL is dead).
    let public_url = c
        .sources()
        .iter()
        .find(|s| s.id == "public")
        .unwrap()
        .url
        .clone();
    let back = catalog_save(
        &settings,
        home,
        &c,
        source_input("Anything", public_url),
        NOW,
    )
    .unwrap();
    assert_eq!(back.id, "public");
    assert!(back.builtin && back.enabled);
    assert_eq!(ids(&catalogs(&settings, home, &c)), ["public"]);
    assert!(settings.get().skills.catalogs.is_empty());
}

#[test]
fn removed_public_frees_its_name_and_old_nanosandbox_switch_is_dropped() {
    let mut rows = vec![
        crate::skill_store::CatalogSetting {
            id: "nanosandbox".into(),
            enabled: false,
            builtin: true,
            ..Default::default()
        },
        crate::skill_store::CatalogSetting {
            id: "public".into(),
            enabled: false,
            builtin: true,
            removed: true,
            ..Default::default()
        },
        crate::skill_store::CatalogSetting {
            id: "0123456789abcdef".into(),
            name: "Public".into(),
            url: "https://example.test/list.json".into(),
            ..Default::default()
        },
    ];
    let notices = crate::skill_store::sanitize_catalogs(&mut rows);
    assert!(notices.is_empty(), "{notices:?}");
    let ids: Vec<&str> = rows.iter().map(|r| r.id.as_str()).collect();
    assert_eq!(ids, ["public", "0123456789abcdef"]);
}

#[test]
fn read_file_fills_the_form_without_storing() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let settings = settings_in(home);
    let folder = home.join("my-skill");
    std::fs::create_dir_all(&folder).unwrap();
    let file = folder.join("SKILL.md");
    std::fs::write(
        &file,
        "---\ndescription: Does things\nwhen_to_use: Always\nallowed-tools: Read, Grep\n---\n# Body\n\ntext\n",
    )
    .unwrap();
    let input = read_file(&file).unwrap();
    assert_eq!(input.id, None);
    assert_eq!(input.name, "my-skill");
    assert_eq!(input.description, "Does things");
    assert!(input.body.contains("# Body"), "{}", input.body);
    assert!(!input.default);
    assert!(skill_store::list(&settings).is_empty());

    // Too large or missing: refused.
    let big = home.join("big.md");
    std::fs::write(&big, "x".repeat(SKILL_FILE_MAX + 1)).unwrap();
    assert!(read_file(&big).unwrap_err().message.contains("too large"));
    assert!(read_file(&home.join("none.md")).is_err());
}

#[test]
fn save_refuses_unreachable_or_bad_json() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let settings = settings_in(home);
    let r = routes(&["alpha"], &[]);
    let base = serve(r.clone());
    let c = client(&base);
    set(&r, "/bad.json", Some("<html>not json</html>".into()));
    set(&r, "/obj.json", Some(r#"{"items":[]}"#.into()));
    put_custom(&r, "/team/skills.json", &["one", "two"]);

    // Unreachable: refused with the fetch error, nothing stored.
    let dead = dead_url();
    let err = catalog_save(
        &settings,
        home,
        &c,
        source_input("Team", format!("{dead}/skills.json")),
        NOW,
    )
    .unwrap_err();
    assert_eq!(err.code, ApiErrorCode::Conflict);
    assert!(err.message.contains("Failed to fetch"), "{}", err.message);
    // Not a list: refused with the parse error.
    for path in ["/bad.json", "/obj.json", "/missing.json"] {
        let err = catalog_save(
            &settings,
            home,
            &c,
            source_input("Team", format!("{base}{path}")),
            NOW,
        )
        .unwrap_err();
        assert!(err.message.contains(path), "{}", err.message);
    }
    assert!(settings.get().skills.catalogs.is_empty());

    // A list: saved, with its count, listed after the built-ins.
    let saved = catalog_save(
        &settings,
        home,
        &c,
        source_input("Team", format!("{base}/team/skills.json")),
        NOW,
    )
    .unwrap();
    assert_eq!(saved.count, Some(2));
    assert!(!saved.builtin && saved.enabled);
    assert_eq!(saved.fetched_ms, NOW);
    let list = catalogs(&settings, home, &c);
    assert_eq!(ids(&list), ["public", saved.id.as_str()]);
    assert_eq!(list[1].count, Some(2));
    // Its skills are in the catalog right away.
    let cat = catalog(&settings, home, &c, false, NOW);
    let got: Vec<(String, String)> = cat
        .items
        .iter()
        .map(|i| (i.name.clone(), i.source_name.clone()))
        .collect();
    assert_eq!(
        got,
        [
            ("alpha".to_string(), "Public".to_string()),
            ("one".to_string(), "Team".to_string()),
            ("two".to_string(), "Team".to_string()),
        ]
    );
    // A second source of the same name (any case) is refused.
    let err = catalog_save(
        &settings,
        home,
        &c,
        source_input("team", format!("{base}/team/skills.json")),
        NOW,
    )
    .unwrap_err();
    assert_eq!(err.message, "Name: A catalog named team exists");

    // Editing to a bad URL is refused and keeps the source as it was.
    let err = catalog_save(
        &settings,
        home,
        &c,
        CatalogSourceInput {
            id: Some(saved.id.clone()),
            ..source_input("Team", format!("{base}/bad.json"))
        },
        NOW,
    )
    .unwrap_err();
    assert!(err.message.contains("bad.json"));
    let stored = &settings.get().skills.catalogs[0];
    assert_eq!(stored.url, format!("{base}/team/skills.json"));
    // Editing the name keeps its id.
    let renamed = catalog_save(
        &settings,
        home,
        &c,
        CatalogSourceInput {
            id: Some(saved.id.clone()),
            ..source_input("Team skills", format!("{base}/team/skills.json"))
        },
        NOW,
    )
    .unwrap();
    assert_eq!(renamed.id, saved.id);
    assert_eq!(renamed.name, "Team skills");
}

#[test]
fn url_rule() {
    use crate::validation::catalog_url;
    assert!(catalog_url("https://skills.example.com/list.json").is_ok());
    assert!(catalog_url("http://localhost:8080/x.json").is_ok());
    assert!(catalog_url("http://127.0.0.1/x.json").is_ok());
    let msg = "Use an https:// address (http:// only for localhost)";
    for bad in [
        "http://example.com",
        "http://localhost.example.com/x",
        "http://localhost@other.example/x",
        "https://?x",
    ] {
        assert_eq!(catalog_url(bad).unwrap_err(), msg, "{bad}");
    }
    assert_eq!(
        catalog_url("ftp://example.com").unwrap_err(),
        "Enter a full URL (https://…)"
    );

    // Saving checks it before any fetch.
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let settings = settings_in(home);
    let c = client(&dead_url());
    let err = catalog_save(
        &settings,
        home,
        &c,
        source_input("Team", "http://example.com/x.json".into()),
        NOW,
    )
    .unwrap_err();
    assert_eq!(err.message, format!("URL: {msg}"));
    let err = catalog_save(
        &settings,
        home,
        &c,
        source_input("", "https://x.test/a".into()),
        NOW,
    )
    .unwrap_err();
    assert_eq!(err.message, "Name: Fill in this field.");
}

#[test]
fn disabled_source_not_listed() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let settings = settings_in(home);
    let r = two_catalogs(&["alpha"], &["pub-one"]);
    let base = serve(r.clone());
    let c = client(&base);
    let other = add_other(&settings, &base);
    put_custom(&r, "/team/skills.json", &["one"]);
    let team = catalog_save(
        &settings,
        home,
        &c,
        source_input("Team", format!("{base}/team/skills.json")),
        NOW,
    )
    .unwrap();
    let all = catalog(&settings, home, &c, false, NOW);
    assert_eq!(all.items.len(), 3);

    catalog_set_enabled(&settings, home, &c, &team.id, false).unwrap();
    catalog_set_enabled(&settings, home, &c, &other, false).unwrap();
    let list = catalog(&settings, home, &c, false, NOW);
    assert_eq!(names(&list), [("alpha".to_string(), "public".to_string())]);
    // Its skills can't be added while it is off.
    let out = add(
        &settings,
        home,
        &c,
        vec![AddSkill::Catalog {
            name: "one".into(),
            source: Some(team.id.clone()),
        }],
        NOW,
    );
    assert!(out[0].ok.is_none(), "{out:?}");

    // On again: listed again.
    catalog_set_enabled(&settings, home, &c, &team.id, true).unwrap();
    let list = catalog(&settings, home, &c, false, NOW);
    assert_eq!(
        names(&list),
        [
            ("alpha".to_string(), "public".to_string()),
            ("one".to_string(), team.id.clone()),
        ]
    );
}

#[test]
fn same_name_two_sources_two_rows() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let settings = settings_in(home);
    let r = routes(&["alpha"], &[]);
    let base = serve(r.clone());
    let c = client(&base);
    put_custom(&r, "/team/skills.json", &["alpha"]);
    let team = catalog_save(
        &settings,
        home,
        &c,
        source_input("Team", format!("{base}/team/skills.json")),
        NOW,
    )
    .unwrap();
    let list = catalog(&settings, home, &c, false, NOW);
    let rows: Vec<(&str, &str, &str)> = list
        .items
        .iter()
        .map(|i| {
            (
                i.name.as_str(),
                i.source_id.as_str(),
                i.source_name.as_str(),
            )
        })
        .collect();
    assert_eq!(
        rows,
        [
            ("alpha", "public", "Public"),
            ("alpha", team.id.as_str(), "Team")
        ]
    );

    // Added from the custom source: its content and its source id.
    let out = add(
        &settings,
        home,
        &c,
        vec![AddSkill::Catalog {
            name: "alpha".into(),
            source: Some(team.id.clone()),
        }],
        NOW,
    );
    assert_eq!(out[0].key, format!("catalog:{}/alpha", team.id));
    let e = out[0].ok.clone().expect("added");
    assert!(out[0].added);
    assert_eq!(
        e.source,
        SkillSource::Catalog {
            catalog: team.id.clone(),
            url: None
        }
    );
    assert!(skill_store::content(home, &e.id)
        .unwrap()
        .content
        .contains("custom"));
    // The store name stays unique: the other row says it is taken.
    let out = add(
        &settings,
        home,
        &c,
        vec![AddSkill::Catalog {
            name: "alpha".into(),
            source: Some("public".into()),
        }],
        NOW,
    );
    assert_eq!(out[0].error.as_deref(), Some("Already installed: alpha"));
    let list = catalog(&settings, home, &c, false, NOW);
    assert!(list
        .items
        .iter()
        .all(|i| i.installed_id.as_deref() == Some(e.id.as_str())));
}

#[test]
fn removed_source_keeps_installed_skill() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let settings = settings_in(home);
    let r = routes(&["alpha"], &[]);
    let base = serve(r.clone());
    let c = client(&base);
    put_custom(&r, "/team/skills.json", &["one"]);
    let team = catalog_save(
        &settings,
        home,
        &c,
        source_input("Team", format!("{base}/team/skills.json")),
        NOW,
    )
    .unwrap();
    let out = add(&settings, home, &c, vec![catalog_item("one")], NOW);
    let one = out[0].ok.clone().expect("added");
    assert_eq!(skill_store::entry_catalog_id(&one), Some(team.id.as_str()));
    // The source changes, then is removed.
    set(
        &r,
        "/team/skills/one.md",
        Some(md("one", "# one\n\nchanged")),
    );
    catalog_delete(&settings, home, &team.id).unwrap();
    assert_eq!(ids(&catalogs(&settings, home, &c)), ["public"]);
    assert!(catalog_delete(&settings, home, &team.id).is_err());

    // The skill stays; its source's items are gone; no update is offered.
    let kept: Vec<String> = skill_store::list(&settings)
        .into_iter()
        .map(|e| e.id)
        .collect();
    assert_eq!(kept, std::slice::from_ref(&one.id));
    let list = catalog(&settings, home, &c, true, NOW + HOUR_MS);
    assert_eq!(names(&list), [("alpha".to_string(), "public".to_string())]);
    assert!(list.items.iter().all(|i| !i.update_available));
    let err = update(&settings, home, &c, &one.id, NOW + HOUR_MS).unwrap_err();
    assert_eq!(err.message, "The catalog of one was removed");
    let err = update_preview(&settings, home, &c, &one.id, NOW + HOUR_MS).unwrap_err();
    assert_eq!(err.message, "The catalog of one was removed");
    assert!(skill_store::content(home, &one.id)
        .unwrap()
        .content
        .contains("custom"));
}

#[test]
fn failed_refresh_retried_on_next_refresh_even_if_fresh() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let settings = settings_in(home);
    let r = two_catalogs(&["alpha"], &["pub-one"]);
    let hits = Arc::new(AtomicUsize::new(0));
    let base = serve_counted(r.clone(), hits.clone());
    let c = client(&base);
    add_other(&settings, &base);
    let n = || hits.load(Ordering::SeqCst);

    let ok = catalog(&settings, home, &c, false, NOW);
    assert!(!ok.offline);
    assert_eq!(n(), 2);
    // A Refresh fails for the other catalog (the cache is fresh).
    set(&r, "/other.json", None);
    let failed = catalog(&settings, home, &c, true, NOW + HOUR_MS);
    assert!(failed.offline);
    assert_eq!(n(), 4);
    let src = catalogs(&settings, home, &c);
    assert!(src[1].last_error.as_deref().unwrap().contains("other.json"));
    assert_eq!(src[1].count, Some(1));
    assert!(src[0].last_error.is_none());
    // The next Refresh tries again at once (inside the backoff, cache fresh).
    set(&r, "/other.json", Some("[]".into()));
    let again = catalog(&settings, home, &c, true, NOW + HOUR_MS + MIN_MS);
    assert_eq!(n(), 6);
    assert!(!again.offline);
    assert!(catalogs(&settings, home, &c)[1].last_error.is_none());

    // A failed Refresh is also retried by a plain list once the backoff
    // has passed, though the cache is fresh (only the failed catalog).
    set(&r, "/other.json", None);
    catalog(&settings, home, &c, true, NOW + 2 * HOUR_MS);
    assert_eq!(n(), 8);
    let within = catalog(&settings, home, &c, false, NOW + 2 * HOUR_MS + 5 * MIN_MS);
    assert!(within.offline);
    assert_eq!(n(), 8);
    set(&r, "/other.json", Some("[]".into()));
    let after = catalog(&settings, home, &c, false, NOW + 2 * HOUR_MS + 11 * MIN_MS);
    assert_eq!(n(), 9);
    assert!(!after.offline);
}
