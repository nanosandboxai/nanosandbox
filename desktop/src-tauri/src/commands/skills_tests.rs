use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use sandbox::AgentsRegistryClient;

use super::*;
use crate::skill_store::{self, SkillInput, SkillSource};

const HOUR_MS: u64 = 3_600_000;
const MIN_MS: u64 = 60_000;
const NOW: u64 = 1_000 * HOUR_MS;

type Routes = Arc<Mutex<Vec<(String, String)>>>;

/// Serve `routes` (path -> body, changeable while it runs) on localhost;
/// 404 for anything else.
fn serve(routes: Routes) -> String {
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
            if path.ends_with("local.json") || path.ends_with("public.json") {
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
fn dead_url() -> String {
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
fn routes(names: &[&str], missing: &[&str]) -> Routes {
    let catalog: Vec<String> = names
        .iter()
        .map(|n| format!(r#"{{"name":"{n}","description":"{n} skill","path":"skills/{n}.md"}}"#))
        .collect();
    let mut r = vec![
        (
            "/local.json".to_string(),
            format!("[{}]", catalog.join(",")),
        ),
        ("/public.json".to_string(), "[]".to_string()),
    ];
    for n in names.iter().filter(|n| !missing.contains(n)) {
        r.push((format!("/skills/{n}.md"), md(n, &format!("# {n}\n\nv1"))));
    }
    Arc::new(Mutex::new(r))
}

fn client(base: &str) -> AgentsRegistryClient {
    AgentsRegistryClient::online_only().with_catalog_urls(
        &format!("{base}/public.json"),
        &format!("{base}/local.json"),
        base,
    )
}

fn settings_in(dir: &Path) -> SettingsStore {
    SettingsStore::open(crate::settings_store::settings_file(dir))
}

fn catalog_item(name: &str) -> AddSkill {
    AddSkill::Catalog { name: name.into() }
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
    assert_eq!(alpha.name, "alpha");
    assert_eq!(
        alpha.source,
        SkillSource::Catalog {
            catalog: "nanosandbox".into(),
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
    assert_eq!(first.items[0].source, "nanosandbox");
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
                    .to_string(),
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

/// The hosted nanosandbox catalog with `local`, the public one with
/// `public` (metadata only).
fn two_catalogs(local: &[&str], public: &[&str]) -> Routes {
    let r = routes(local, &[]);
    let items: Vec<String> = public
        .iter()
        .map(|n| {
            format!(r#"{{"name":"{n}","description":"p","sourceUrl":"https://example.test/{n}"}}"#)
        })
        .collect();
    set(&r, "/public.json", Some(format!("[{}]", items.join(","))));
    r
}

/// Serve `body` at `path` (`None`: 404).
fn set(r: &Routes, path: &str, body: Option<String>) {
    let mut r = r.lock().unwrap();
    r.retain(|(p, _)| p != path);
    if let Some(b) = body {
        r.push((path.to_string(), b));
    }
}

fn names(list: &CatalogList) -> Vec<(String, String)> {
    list.items
        .iter()
        .map(|i| (i.name.clone(), i.source.clone()))
        .collect()
}

#[test]
fn catalog_partial_failure_merges_cached_items() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let settings = settings_in(home);
    let r = two_catalogs(&["alpha"], &["pub-one"]);
    let c = client(&serve(r.clone()));
    let first = catalog(&settings, home, &c, false, NOW);
    assert!(!first.offline);

    // The public catalog fails; the nanosandbox one has a new skill.
    set(&r, "/public.json", None);
    let local = r#"[{"name":"alpha","description":"a","path":"skills/alpha.md"},
        {"name":"beta","description":"b","path":"skills/beta.md"}]"#;
    set(&r, "/local.json", Some(local.to_string()));
    let merged = catalog(&settings, home, &c, true, NOW + HOUR_MS);
    assert!(merged.offline);
    assert_eq!(
        names(&merged),
        [
            ("alpha".to_string(), "nanosandbox".to_string()),
            ("beta".to_string(), "nanosandbox".to_string()),
            ("pub-one".to_string(), "public".to_string()),
        ]
    );
    // The merge is cached: within the backoff it comes back as is.
    let again = catalog(&settings, home, &c, false, NOW + HOUR_MS + MIN_MS);
    assert!(again.offline);
    assert_eq!(names(&again), names(&merged));

    // Both answer again: fresh, not offline.
    set(&r, "/public.json", Some("[]".to_string()));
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
    set(&r, "/public.json", None);
    let hits = Arc::new(AtomicUsize::new(0));
    let c = client(&serve_counted(r.clone(), hits.clone()));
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
    assert_eq!(n(), 6);
}
