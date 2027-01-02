use super::*;
use crate::extra_volumes::ExtraVolume;

#[test]
fn texts_are_cleaned_and_cut() {
    assert_eq!(clean("a\u{202e}b\nc\u{200b}d", 10), "abcd");
    assert_eq!(clean("abcdef", 4), "abc…");
    assert_eq!(clean("abcd", 4), "abcd");
}

fn read(line: &str) -> AddOnView {
    match serde_json::from_str(line).expect("a line") {
        Line::View(raw) => view("Acme Lab", *raw),
        _ => panic!("not a view"),
    }
}

#[test]
fn a_view_keeps_only_what_the_app_shows() {
    let empty = read(r#"{"is":"view","new_part":1}"#);
    assert_eq!((empty.name.as_str(), empty.menu.len()), ("Acme Lab", 0));
    let v = read(
        r#"{"is":"view","account":{"name":"Dana"},
        "menu":[{"heading":"Two computers"},{"item":"out","label":"Sign out"},{"item":"--x","label":"no"},
          {"item":"later","label":"Later","off":"Not now"}],
        "box":{"label":"Hours left","value":"12","tone":"info","item":"hours"},
        "dialog":{"title":"Finish","text":"…","buttons":[{"item":"again","label":"Again"}],"close":"cancel"}}"#,
    );
    assert_eq!(v.menu.len(), 3);
    for (id, offered) in [
        ("out", true),
        ("hours", true),
        ("again", true),
        ("cancel", false),
        ("later", false),
        ("--x", false),
        ("other", false),
    ] {
        assert_eq!(v.offers(id), offered, "{id}");
    }
    assert!(v.closes_with("cancel"));
    let many = format!(
        r#"{{"is":"view","menu":[{}]}}"#,
        [r#"{"heading":"x"}"#; 20].join(",")
    );
    assert_eq!(read(&many).menu.len(), MAX_MENU);
}

/// The whole way, with a script as the program.
#[cfg(unix)]
mod running {
    use std::os::unix::fs::PermissionsExt;

    use super::*;
    use crate::addon::tests as signed;
    use crate::addon_form::{AddOnAccess, AddOnValue, Values, Wanted};
    use crate::addon_look::{AddOnEntryKind, AddOnFileStatus, AddOnHasKind, AddOnLook, AddOnSeen};
    use crate::addon_place_project::{
        delete, PlaceHome, PlaceProjectForm, PlaceProjectRepository, PlaceProjectSheet,
    };
    use crate::addon_project::Repository;
    use crate::addon_terminal::{
        AddOnTerminalEvent, AddOnTerminalOf, AddOnTerminalSize, Terminals,
    };

    #[derive(Default)]
    struct Seen(Mutex<Vec<String>>);

    impl Seen {
        fn add(&self, line: String) {
            self.0.lock().unwrap().push(line);
        }
        fn count(&self, start: &str) -> usize {
            self.0
                .lock()
                .unwrap()
                .iter()
                .filter(|l| l.starts_with(start))
                .count()
        }
        fn wait(&self, start: &str) {
            let until = Instant::now() + Duration::from_secs(20);
            while self.count(start) == 0 {
                assert!(
                    Instant::now() < until,
                    "no {start}: {:?}",
                    self.0.lock().unwrap()
                );
                std::thread::sleep(Duration::from_millis(10));
            }
        }
    }

    impl Host for Seen {
        fn show(&self, view: Option<&AddOnView>) {
            self.add(match view {
                Some(v) => format!("show {}", v.foot.as_ref().map_or("", |b| &b.label)),
                None => "gone".into(),
            });
        }
        fn notice(&self, n: AddOnNotice) {
            self.add(format!("notice {}: {}", n.name, n.title));
        }
        fn open(&self, page: &url::Url) {
            self.add(format!("open {page}"));
        }
        fn log(&self, line: &str) {
            self.add(format!("log {line}"));
        }
    }

    fn cfg(tmp: &Path, script: &str) -> Cfg {
        let dir = tmp.join("desktop/addon");
        signed::put_program(&dir, format!("#!/bin/sh\n{script}\n").as_bytes());
        let program = dir.join("bin/acme-lab");
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
        Cfg {
            dirs: vec![tmp.join("none"), dir],
            trust: signed::trust(),
            system: signed::SYSTEM.into(),
            home: tmp.to_owned(),
        }
    }

    #[test]
    fn it_shows_what_the_addon_sends_and_opens_one_page_for_a_choice() {
        let tmp = tempfile::tempdir().unwrap();
        // Each line it gets is the box's label, or asks for two pages.
        let cfg = cfg(
            tmp.path(),
            r#"echo '{"is":"ready","format":1}'
echo 'not json'
echo '{"is":"open","page":"https://example.test/unasked"}'
echo '{"is":"notice","title":"Hello"}'
echo '{"is":"view","menu":[{"item":"go","label":"Go"}],"box":{"label":"first"},"dialog":{"title":"T","text":"","close":"shut"}}'
while read -r line; do case "$line" in
*chosen*) echo '{"is":"open","page":"https://example.test/a"}'
  echo '{"is":"open","page":"https://example.test/b"}'
  echo "{\"is\":\"view\",\"menu\":[{\"item\":\"go\",\"label\":\"Go\"}],\"box\":{\"label\":\"home ${NANOSB_HOME:+set} ${CARGO_PKG_NAME:-clear}\"}}";;
esac; done
echo ended > "$NANOSB_HOME/ended""#,
        );
        let (runner, seen) = (Runner::default(), Seen::default());
        std::thread::scope(|s| {
            s.spawn(|| runner.run_once(&cfg, &addon_of(&cfg), &seen));
            seen.wait("show first");
            seen.wait("notice Acme Lab: Hello");
            runner.choose("other");
            runner.focus(true);
            // Closing a dialog is told, and asks for no page.
            runner.choose("shut");
            seen.wait("show home set clear");
            assert_eq!(seen.count("open "), 0);
            runner.choose("go");
            seen.wait("open ");
            std::thread::sleep(Duration::from_millis(100));
            assert_eq!(seen.count("open "), 1);
            assert_eq!(seen.count("open https://example.test/a"), 1);
            // Closing its input ends it.
            runner.lock().to = None;
        });
        assert!(tmp.path().join("ended").exists());
        assert!(cfg.seen().exists());
    }

    fn addon_of(cfg: &Cfg) -> AddOn {
        addon::newest(&cfg.dirs, &cfg.trust, &cfg.system, &cfg.seen(), |_, why| {
            panic!("{why}")
        })
        .expect("an add-on")
    }

    #[test]
    fn one_that_keeps_ending_is_left_alone() {
        let tmp = tempfile::tempdir().unwrap();
        let cfg = cfg(
            tmp.path(),
            r#"echo x >> "$NANOSB_HOME/starts"; echo '{"is":"ready","format":2}'"#,
        );
        let (runner, seen) = (Runner::default(), Seen::default());
        runner.run(&cfg, &seen);
        let starts = std::fs::read_to_string(tmp.path().join("starts")).unwrap();
        assert_eq!(starts.lines().count(), 1 + AGAIN.len());
        // One that never got ready does not count as run.
        assert!(!cfg.seen().exists());
        assert!(runner.view().is_none());
    }

    #[test]
    fn a_changed_program_never_starts() {
        let tmp = tempfile::tempdir().unwrap();
        let cfg = cfg(tmp.path(), r#"touch "$NANOSB_HOME/started""#);
        let program = tmp.path().join("desktop/addon/bin/acme-lab");
        std::fs::write(&program, "#!/bin/sh\ntouch \"$NANOSB_HOME/started\" #\n").unwrap();
        let seen = Seen::default();
        Runner::default().run(&cfg, &seen);
        assert_eq!(seen.count("log add-on in"), 1);
        assert!(!tmp.path().join("started").exists());
    }

    #[test]
    fn an_endless_line_ends_it() {
        let tmp = tempfile::tempdir().unwrap();
        let cfg = cfg(
            tmp.path(),
            r#"echo '{"is":"ready","format":1}'; tr '\0' a < /dev/zero"#,
        );
        let seen = Seen::default();
        let ended = Runner::default().run_once(&cfg, &addon_of(&cfg), &seen);
        assert_eq!(ended.unwrap_err(), "its output closed");
    }

    #[test]
    fn a_places_sandboxes_are_listed_and_answer() {
        let tmp = tempfile::tempdir().unwrap();
        // It refuses a stop, never answers a remove, and lists for a place it does not have.
        let cfg = cfg(
            tmp.path(),
            r#"echo '{"is":"ready","format":1}'
echo '{"is":"view","places":[{"id":"lab","name":"Acme Lab"}]}'
echo '{"is":"sandboxes","place":"other","list":[{"id":"x","name":"x","state":"running"}]}'
echo '{"is":"sandboxes","place":"lab","list":[{"id":"--x","name":"bad","state":"running"},{"id":"b1","name":"later","state":"dreaming"},{"id":"a1","name":"one","state":"running","started_ms":5,"can":["stop","fly","stop","remove","page"]}]}'
echo '{"is":"view","places":[{"id":"lab","name":"Acme Lab"}],"box":{"label":"ready"}}'
while read -r line; do id=$(echo "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
case "$line" in
*'"start"'*) echo "{\"is\":\"answer\",\"id\":$id,\"ok\":{}}";;
*'"page"'*) echo '{"is":"open","page":"https://example.test/a1"}'
  echo '{"is":"open","page":"https://example.test/more"}'
  echo "{\"is\":\"answer\",\"id\":$id,\"ok\":{}}";;
*'"stop"'*) echo "{\"is\":\"answer\",\"id\":$id,\"error\":\"Not now.\"}"
  echo '{"is":"sandboxes","place":"lab","list":[{"id":"a1","name":"one","state":"stopped","can":["start","remove"]}]}';;
esac; done"#,
        );
        let (runner, seen) = (Runner::default(), Seen::default());
        std::thread::scope(|s| {
            s.spawn(|| runner.run_once(&cfg, &addon_of(&cfg), &seen));
            seen.wait("show ready");
            let view = runner.view().unwrap();
            assert_eq!(
                view.places[0].sandboxes[0].can,
                [AddOnAct::Stop, AddOnAct::Remove, AddOnAct::Page]
            );
            // A list stays when a new view comes.
            let names: Vec<_> = view.places[0]
                .sandboxes
                .iter()
                .map(|s| s.name.as_str())
                .collect();
            assert_eq!((view.places.len(), names), (1, vec!["one"]));
            assert!(
                runner.act("lab", "a1", AddOnAct::Start).is_err(),
                "not offered"
            );
            // One page, and only while the person has the window.
            assert_eq!(runner.act("lab", "a1", AddOnAct::Page), Ok(()));
            assert_eq!(seen.count("open "), 0);
            runner.focus(true);
            assert_eq!(runner.act("lab", "a1", AddOnAct::Page), Ok(()));
            assert_eq!(seen.count("open https://example.test/a1"), 1);
            assert_eq!(seen.count("open "), 1);
            let refused = runner.act("lab", "a1", AddOnAct::Stop);
            assert_eq!(refused, Err(Fault::Refused("Not now.".into())));
            let until = Instant::now() + Duration::from_secs(20);
            while runner.act("lab", "a1", AddOnAct::Start).is_err() {
                assert!(Instant::now() < until, "never offered");
            }
            let silent = runner.act("lab", "a1", AddOnAct::Remove);
            assert_eq!(silent, Err(Fault::Silent));
            assert!(runner.lock().asked.is_empty());
            runner.lock().to = None;
        });
    }

    #[test]
    fn looks_into_a_places_sandbox() {
        let tmp = tempfile::tempdir().unwrap();
        let cfg = cfg(
            tmp.path(),
            r#"echo '{"is":"ready","format":1}'
echo '{"is":"view","places":[{"id":"lab","name":"Acme Lab"}]}'
echo '{"is":"sandboxes","place":"lab","list":[{"id":"a1","name":"one","state":"running","paused":true,"steps":[{"id":"image","label":"Getting\u202e it","state":"failed","elapsed_ms":7},{"id":"later","label":"New","state":"skipped"}],"facts":[{"label":"Size","value":"Small"},{"label":"Size","value":"Two"}],"can":["files","changes","pause","dance","sessions","gets","pull_request"]}]}'
echo '{"is":"view","places":[{"id":"lab","name":"Acme Lab"}],"box":{"label":"ready"}}'
while read -r line; do id=$(echo "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
say() { echo "{\"is\":\"answer\",\"id\":$id,\"ok\":$1}"; }
case "$line" in
*'"do":"folder"'*'"path":"src"'*) say '{"entries":[{"name":"a.rs","kind":"file","size":3},{"name":"s","kind":"socket"}],"later":1}';;
*'"do":"changes"'*) say '{"repositories":[{"path":"shop","files":[{"path":"a","status":"moved"}]}]}';;
*'"do":"look"'*'"do":"pull_request"'*) say '{"problem":"It needs your login.","give":{"item":"login-0","label":"Give login"}}';;
*'"do":"pull_request"'*'"title":"Late"'*) ;;
*'"do":"pull_request"'*) say '{"branch":"agent/one","number":7,"url":"https://git.example.test/7","open_at":null}';;
*'"item":"login-0"'*) echo '{"is":"open","page":"https://example.test/login"}';;
*'"do":"diff"'*) say '{}';;
*'"do":"sessions"'*) say '{"supported":true,"sessions":[{"id":"0f","title":"Fix\u202e it","updated_ms":5,"messages":2}]}';;
*'"do":"gets"'*) say '{"entries":[{"id":"r","kind":"skill","name":"review"},{"id":"h","kind":"hat","name":"hat"}]}';;
*'"do":"forget"'*'"session":"0f"'*) say '{}';;
*'"do":"pause"'*) say '{}';;
esac; done"#,
        );
        let (runner, seen) = (Runner::default(), Seen::default());
        std::thread::scope(|s| {
            s.spawn(|| runner.run_once(&cfg, &addon_of(&cfg), &seen));
            seen.wait("show ready");
            // What a later add-on says is left out, and the rest stays.
            let one = runner.view().unwrap().places[0].sandboxes[0].clone();
            assert!(one.paused && one.can.len() == 6);
            assert_eq!((one.steps.len(), one.facts.len()), (1, 1));
            assert_eq!(one.steps[0].label, "Getting it");
            let path = || "src".to_string();
            let folder = AddOnLook::Folder { path: path() }.ask(&runner, "lab", "a1");
            let Ok(AddOnSeen::Folder(folder)) = folder else {
                panic!("{folder:?}")
            };
            assert_eq!(folder.entries[1].kind, AddOnEntryKind::Other);
            assert_eq!((folder.entries[0].size, folder.more), (Some(3.0), false));
            let changes = AddOnLook::Changes.ask(&runner, "lab", "a1");
            let Ok(AddOnSeen::Changes(changes)) = changes else {
                panic!("{changes:?}")
            };
            let file = &changes.repositories[0].files[0];
            assert_eq!(file.status, AddOnFileStatus::Changed);
            let sessions = AddOnLook::Sessions.ask(&runner, "lab", "a1");
            let Ok(AddOnSeen::Sessions(sessions)) = sessions else {
                panic!("{sessions:?}")
            };
            assert_eq!(sessions.sessions[0].title, "Fix it");
            assert_eq!(runner.forget("lab", "a1", "0f"), Ok(()));
            let gets = AddOnLook::Gets.ask(&runner, "lab", "a1");
            let Ok(AddOnSeen::Gets(gets)) = gets else {
                panic!("{gets:?}")
            };
            assert_eq!(gets.entries[1].kind, AddOnHasKind::Other);
            assert!(AddOnLook::Usage.ask(&runner, "lab", "a1").is_err());
            // The way out of a problem can be chosen once it was shown.
            let look = AddOnLook::PullRequest { repository: path() };
            let Ok(AddOnSeen::PullRequest(pr)) = look.ask(&runner, "lab", "a1") else {
                panic!("no answer")
            };
            assert!(pr.plan.is_none() && pr.give.is_some());
            runner.focus(true);
            runner.choose("login-0");
            seen.wait("open https://example.test/login");
            let mut wanted = crate::addon_pr::AddOnPrWanted {
                repository: path(),
                branch: "agent/one".into(),
                title: "One".into(),
                text: String::new(),
                draft: false,
                commit: None,
            };
            let made = wanted.make(&runner, "lab", "a1").unwrap();
            assert_eq!(made.page.as_deref(), Some("https://git.example.test/7"));
            // Without an answer nobody knows whether it was made.
            wanted.title = "Late".into();
            assert_eq!(wanted.make(&runner, "lab", "a1"), Err(Fault::Silent));
            wanted.branch = "main..x".into();
            let refused = wanted.make(&runner, "lab", "a1");
            assert!(matches!(refused, Err(Fault::Refused(_))));
            // An answer without what was asked for, and something not offered.
            let diff = AddOnLook::Diff {
                repository: path(),
                file: path(),
            };
            assert!(diff.ask(&runner, "lab", "a1").is_err());
            let logs = AddOnLook::Logs.ask(&runner, "lab", "a1");
            assert!(matches!(logs, Err(Fault::Refused(_))));
            assert!(runner.act("lab", "a1", AddOnAct::Files).is_err());
            assert_eq!(runner.act("lab", "a1", AddOnAct::Pause), Ok(()));
            runner.lock().to = None;
        });
    }

    #[test]
    fn the_library_of_a_place_is_changed_on_its_page() {
        use crate::addon_library::*;
        let tmp = tempfile::tempdir().unwrap();
        let cfg = cfg(
            tmp.path(),
            r#"echo '{"is":"ready","format":1}'
echo '{"is":"view","places":[{"id":"lab","name":"Acme Lab","library":["secrets","pets"]}],"box":{"label":"ready"}}'
while read -r line; do id=$(echo "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
echo "$line" >> "$NANOSB_HOME/asked"
case "$line" in
*'"library"'*) echo "{\"is\":\"answer\",\"id\":$id,\"ok\":{\"entries\":[{\"id\":\"e1\",\"revision\":\"3\",\"name\":\"k\\u202ey\",\"projects\":[\"p\"],\"sandboxes\":2,\"sign_in\":\"later\"},{\"id\":\"../x\",\"revision\":\"1\",\"name\":\"Odd\"}]}}";;
*'"library_entry"'*) echo "{\"is\":\"answer\",\"id\":$id,\"ok\":{\"revision\":\"3\",\"entry\":{\"name\":\"key\",\"value\":\"leaked\"}}}";;
*'"library_save"'*) echo '{"is":"open","page":"https://example.test/confirm"}'; echo "{\"is\":\"answer\",\"id\":$id,\"ok\":{\"asked\":\"a1\"}}";;
*'"library_asked"'*) echo '{"is":"open","page":"https://example.test/unasked"}'; echo "{\"is\":\"answer\",\"id\":$id,\"ok\":{\"state\":\"answered\",\"results\":[{\"id\":\"e1\",\"state\":\"refused\",\"why\":null}]}}";;
*'"library_sign_in"'*) echo '{"is":"open","page":"https://example.test/sign-in"}'; echo "{\"is\":\"answer\",\"id\":$id,\"ok\":{}}";;
*'"library_sign_out"'*) echo '{"is":"open","page":"https://example.test/unasked"}'; echo "{\"is\":\"answer\",\"id\":$id,\"ok\":{}}";;
*'"library_delete"'*) echo "{\"is\":\"answer\",\"id\":$id,\"error\":\"Changed.\",\"changed\":true}";;
esac; done"#,
        );
        let (runner, seen) = (Runner::default(), Seen::default());
        std::thread::scope(|s| {
            s.spawn(|| runner.run_once(&cfg, &addon_of(&cfg), &seen));
            seen.wait("show ready");
            runner.focus(true);
            let of = |kind| PlaceLibrary {
                place: "lab".into(),
                kind,
            };
            let shown = runner.view().unwrap();
            assert_eq!(shown.places[0].library, [PlaceKind::Secrets]);
            assert!(of(PlaceKind::Skills).entries(&runner).is_err());
            let lab = of(PlaceKind::Secrets);
            let all = lab.entries(&runner).unwrap();
            assert_eq!((all.len(), all[0].name.as_str()), (1, "ky"));
            assert_eq!((all[0].sandboxes, all[0].projects.len()), (2, 1));
            assert_eq!(all[0].sign_in, Some(PlaceSignIn::Unknown), "a newer word");
            let sheet = lab.entry(&runner, "e1").unwrap();
            assert_eq!(sheet.entry.value, None, "no secret comes back");

            let settings = crate::settings_store::settings_file(tmp.path());
            let settings = crate::settings_store::SettingsStore::open(settings);
            let here = Here {
                settings: &settings,
                secrets: &crate::keys::MemoryStore::default(),
                home: tmp.path(),
            };
            let change = || PlaceChange {
                id: "e1".into(),
                revision: Some("3".into()),
                entry: PlaceEntryForm {
                    name: Some("key".into()),
                    // Only an artifact has a file.
                    file: Some("/etc/hosts".into()),
                    ..PlaceEntryForm::default()
                },
                from: None,
                project: None,
            };
            assert!(lab.save(&runner, &here, Vec::new()).is_err());
            let many = (0..21).map(|_| change()).collect();
            assert!(lab.save(&runner, &here, many).is_err());
            let asked = lab.save(&runner, &here, vec![change()]).unwrap();
            assert_eq!(asked.id, "a1");
            seen.wait("open https://example.test/confirm");
            let answer = lab.asked(&runner, "a1").unwrap();
            assert_eq!(answer.results[0].state, PlaceResultState::Refused);
            assert_eq!(seen.count("open"), 1, "only what the person asked for");
            lab.sign_out(&runner, "e1").unwrap();
            assert_eq!(seen.count("open"), 1);
            lab.sign_in(&runner, "e1").unwrap();
            seen.wait("open https://example.test/sign-in");
            let gone = lab.delete(&runner, "e1", "3");
            assert_eq!(gone, Err(Fault::Changed("Changed.".into())));
            let asked = std::fs::read_to_string(tmp.path().join("asked")).unwrap();
            assert!(!asked.contains("/etc/hosts"));
            runner.lock().to = None;
        });
    }

    #[test]
    fn identities_are_listed_and_a_launch_opens_one_page() {
        use crate::addon_identities as its;
        let tmp = tempfile::tempdir().unwrap();
        let cfg = cfg(
            tmp.path(),
            r#"echo '{"is":"ready","format":1}'
echo '{"is":"view","places":[{"id":"lab","name":"Acme Lab","identities":true},{"id":"old","name":"Old"}],"box":{"label":"ready"}}'
echo '{"is":"sandboxes","place":"lab","list":[{"id":"a1","name":"one","state":"running","can":["allow"]}]}'
while read -r line; do id=$(echo "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
case "$line" in
*'"identities"'*) echo '{"is":"open","page":"https://example.test/unasked"}'; echo "{\"is\":\"answer\",\"id\":$id,\"ok\":{\"identities\":[{\"id\":\"i1\",\"name\":\"c\\u202ei\",\"about\":\"read\",\"on\":true,\"used_ms\":-1},{\"id\":\"../x\",\"name\":\"Odd\",\"on\":true}]}}";;
*'"identity_off"'*) echo "{\"is\":\"answer\",\"id\":$id,\"ok\":{}}";;
*'"identity_page"'*) echo '{"is":"open","page":"https://example.test/identities"}'; echo "{\"is\":\"answer\",\"id\":$id,\"ok\":{}}";;
*'"allow"'*) echo '{"is":"open","page":"https://example.test/allow"}'; echo "{\"is\":\"answer\",\"id\":$id,\"ok\":{}}";;
*'"form"'*) echo '{"is":"open","page":"https://example.test/unasked"}'; echo "{\"is\":\"answer\",\"id\":$id,\"ok\":{}}";;
*'"create"'*) echo '{"is":"open","page":"https://example.test/yes"}'; echo '{"is":"open","page":"https://example.test/unasked"}'; echo "{\"is\":\"answer\",\"id\":$id,\"ok\":{\"id\":\"a2\"}}";;
esac; done"#,
        );
        let (runner, seen) = (Runner::default(), Seen::default());
        std::thread::scope(|s| {
            s.spawn(|| runner.run_once(&cfg, &addon_of(&cfg), &seen));
            seen.wait("show ready");
            runner.focus(true);
            assert!(its::list(&runner, "old").is_err());
            let all = its::list(&runner, "lab").unwrap();
            assert_eq!((all.len(), all[0].name.as_str()), (1, "ci"));
            assert_eq!(all[0].used_ms, None);
            its::turn_off(&runner, "lab", "i1").unwrap();
            assert_eq!(seen.count("open"), 0, "only what the person asked for");
            its::open_page(&runner, "lab").unwrap();
            seen.wait("open https://example.test/identities");
            runner.act("lab", "a1", AddOnAct::Allow).unwrap();
            seen.wait("open https://example.test/allow");

            let wanted = Wanted {
                place: "lab",
                agent: "claude",
                project: None,
                repositories: &[],
                home_volume: None,
                again: false,
                values: &Default::default(),
                picks: &Default::default(),
                extras: &[],
            };
            wanted.form(&runner).unwrap();
            let made = wanted.create(&runner, "r-1", &Default::default(), &|_| {});
            assert_eq!(made, Ok(Some("a2".into())));
            seen.wait("open https://example.test/yes");
            assert_eq!(seen.count("open"), 3, "a launch opens one, a form none");
            runner.lock().to = None;
        });
    }

    #[test]
    fn a_place_asks_for_a_new_sandbox_and_makes_it() {
        let tmp = tempfile::tempdir().unwrap();
        // Its first create goes on longer than one silence; the second falls silent.
        let cfg = cfg(
            tmp.path(),
            r#"echo '{"is":"ready","format":1}'
echo '{"is":"view","places":[{"id":"lab","name":"Acme Lab"},{"id":"shut","name":"Shut","off":"Closed"}],"box":{"label":"ready"}}'
while read -r line; do id=$(echo "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
echo "$line" >> "$NANOSB_HOME/asked"
case "$line" in
*'"form"'*) echo "{\"is\":\"answer\",\"id\":$id,\"ok\":{\"fields\":[{\"id\":\"size\",\"label\":\"Size\",\"kind\":\"choice\",\"choices\":[{\"value\":\"s\",\"label\":\"Small\"},{\"value\":\"xl\",\"label\":\"Huge\",\"disabled\":true}],\"value\":\"s\",\"problem\":\"Too small\",\"link\":{\"item\":\"more\",\"label\":\"How it works\"}},{\"id\":\"x\",\"label\":\"X\",\"kind\":\"dial\"},{\"id\":\"on\",\"label\":\"On\",\"kind\":\"switch\",\"value\":\"yes\"},{\"id\":\"task\",\"label\":\"Task\",\"kind\":\"lines\",\"value\":\"a\\\\nb\"},{\"id\":\"t\",\"label\":\"T\",\"kind\":\"text\",\"value\":\"a\\\\nb\"}],\"most\":3,\"cost\":\"1 an hour\",\"copies\":true,\"volumes\":[{\"value\":\"data\",\"label\":\"data\",\"held\":\"In use\"},{\"value\":\"\",\"label\":\"none\"}],\"extras_problem\":{\"data\":\"No path\"},\"links\":[{\"item\":\"money\",\"label\":\"Add money\"},{\"item\":\"../x\",\"label\":\"Odd\"}],\"gets\":[{\"kind\":\"skills\",\"entries\":[{\"id\":\"e-1\",\"name\":\"Review\",\"on\":true},{\"id\":\"../x\",\"name\":\"Odd\",\"on\":true}]},{\"kind\":\"mcp\",\"off\":\"Not here\"},{\"kind\":\"pets\"}],\"repositories\":[{\"address\":\"a\",\"access\":\"none\",\"problem\":\"Gone\",\"give\":{\"item\":\"login-0\",\"label\":\"Give login\"}},{\"address\":\"b\",\"access\":\"private\",\"branches\":[\"main\",\"x\\\\ny\"],\"base\":\"main\"},{\"address\":\"c\",\"access\":\"odd\"}],\"notes\":[\"A note\"],\"problem\":\"Pick a size\"}}";;
*'"r-3"'*) echo "{\"is\":\"answer\",\"id\":$id,\"error\":\"Lost it.\",\"unsure\":true}";;
*'"r-4"'*) echo "{\"is\":\"answer\",\"id\":$id,\"error\":\"Gone.\",\"over\":true}";;
*'"r-1"'*) for n in 1 2 3; do echo "{\"is\":\"progress\",\"id\":$id,\"text\":\"step $n\"}"; sleep 0.8; done
  echo "{\"is\":\"answer\",\"id\":$id,\"ok\":{\"id\":\"a1\"}}";;
esac; done"#,
        );
        let (runner, seen) = (Runner::default(), Seen::default());
        std::thread::scope(|s| {
            s.spawn(|| runner.run_once(&cfg, &addon_of(&cfg), &seen));
            seen.wait("show ready");
            let repositories = [Repository {
                address: "https://github.com/acme/webshop".into(),
                ticked: true,
                ..Repository::default()
            }];
            let values = Values::from([("size".into(), AddOnValue::Text("s".into()))]);
            let picks = [("e-1".to_string(), true)].into();
            let extras = [ExtraVolume {
                name: "data".into(),
                path: "/data-1".into(),
                readonly: true,
            }];
            let wanted = |place| Wanted {
                place,
                agent: "claude",
                project: Some("p-1"),
                repositories: &repositories,
                home_volume: Some("home-1"),
                again: false,
                values: &values,
                picks: &picks,
                extras: &extras,
            };
            let form = wanted("lab").form(&runner).unwrap();
            let ids: Vec<_> = form.fields.iter().map(|f| f.id.as_str()).collect();
            // (A `text` is one line only.)
            assert_eq!(ids, ["size", "task"], "only the fields it knows");
            let task = Some(AddOnValue::Text("a\nb".into()));
            assert_eq!(form.fields[1].value, task);
            let size = &form.fields[0];
            assert_eq!(size.problem.as_deref(), Some("Too small"));
            let off: Vec<_> = size.choices.iter().map(|c| c.disabled).collect();
            assert_eq!(off, [false, true], "a choice can be off");
            assert_eq!((form.most, form.repositories.len()), (3, 2));
            assert_eq!(form.cost.as_deref(), Some("1 an hour"));
            let [data] = &form.volumes.as_ref().unwrap()[..] else {
                panic!("only one with a name")
            };
            assert_eq!(data.held.as_deref(), Some("In use"));
            assert!(form.copies);
            assert_eq!(form.extras_problem["data"], "No path");
            assert_eq!((form.links.len(), &*form.links[0].item), (1, "money"));
            let more = form.fields[0]
                .link
                .as_ref()
                .expect("the page that says more");
            assert_eq!((&*more.item, &*more.label), ("more", "How it works"));
            let [skills, mcp] = &form.gets[..] else {
                panic!("only the kinds it knows")
            };
            assert_eq!((skills.entries.len(), skills.off.is_some()), (1, false));
            assert_eq!(mcp.off.as_deref(), Some("Not here"));
            let [gone, there] = &form.repositories[..] else {
                panic!()
            };
            assert_eq!(gone.access, Some(AddOnAccess::None));
            assert_eq!(gone.problem.as_deref(), Some("Gone"));
            // What the form offered can be chosen, and nothing else.
            let told = || std::fs::read_to_string(tmp.path().join("asked")).unwrap();
            for item in ["login-9", "login-0", "money"] {
                assert!(runner.choose(item));
            }
            let until = Instant::now() + Duration::from_secs(5);
            while !told().contains("\"money\"") && Instant::now() < until {
                std::thread::sleep(Duration::from_millis(10));
            }
            assert!(told().contains("\"login-0\"") && told().contains("\"money\""));
            assert!(!told().contains("login-9"));
            assert_eq!(there.branches, ["main"], "a branch is one line");
            assert_eq!(there.base.as_deref(), Some("main"));
            assert_eq!(form.problem.as_deref(), Some("Pick a size"));
            assert!(matches!(
                wanted("shut").form(&runner),
                Err(Fault::Refused(_))
            ));

            let steps = Mutex::new(Vec::new());
            let step = |text: &str| steps.lock().unwrap().push(text.to_string());
            let variables = [("TOKEN".to_string(), "x".to_string())].into();
            assert_eq!(
                wanted("lab").create(&runner, "r-1", &variables, &step),
                Ok(Some("a1".into()))
            );
            assert_eq!(*steps.lock().unwrap(), ["step 1", "step 2", "step 3"]);
            assert_eq!(
                wanted("lab").create(&runner, "r-2", &variables, &step),
                Err(Fault::Silent)
            );
            assert_eq!(
                wanted("lab").create(&runner, "r-3", &variables, &step),
                Err(Fault::Unsure("Lost it.".into()))
            );
            assert_eq!(
                wanted("lab").create(&runner, "r-4", &variables, &step),
                Err(Fault::Over("Gone.".into()))
            );
            let asked = std::fs::read_to_string(cfg.home.join("asked")).unwrap();
            assert!(
                asked.contains(r#""size":"s""#)
                    && asked.contains("acme/webshop")
                    && asked.contains(r#""project":"p-1""#)
                    && asked.contains("home-1")
                    && asked.contains("/data-1")
            );
            assert!(runner.lock().asked.is_empty());
            runner.lock().to = None;
        });
    }

    #[test]
    fn a_places_projects_are_listed_and_a_new_one_is_made() {
        let tmp = tempfile::tempdir().unwrap();
        let cfg = cfg(
            tmp.path(),
            r#"echo '{"is":"ready","format":1}'
echo '{"is":"view","places":[{"id":"lab","name":"Acme Lab"},{"id":"bare","name":"Bare"}],"box":{"label":"ready"}}'
echo '{"is":"projects","place":"other","list":[]}'
echo '{"is":"projects","place":"lab","list":[{"id":"p1","name":"Web\u202e shop","repositories":[{"address":"https://example.test/a/b","branch":"main"},{"address":"","branch":null}],"last_used_ms":5},{"id":"../x","name":"odd"},{"id":"p1","name":"twice"}]}'
echo '{"is":"sandboxes","place":"lab","list":[{"id":"a1","name":"one","state":"running","project":"Web shop","project_id":"p1"}]}'
echo '{"is":"notice","title":"Listed"}'
while read -r line; do id=$(echo "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
echo "$line" >> "$NANOSB_HOME/asked"
case "$line" in
*'"taken"'*) echo "{\"is\":\"answer\",\"id\":$id,\"error\":\"Another one has this name.\"}";;
*project_home*) echo "{\"is\":\"answer\",\"id\":$id,\"ok\":{\"can\":true,\"about\":\"Moves\"}}";;
*project_new*) echo "{\"is\":\"answer\",\"id\":$id,\"ok\":{\"id\":\"p2\"}}"
  echo '{"is":"projects","place":"lab","list":[],"old":"Not reached"}'; echo '{"is":"view","places":[{"id":"lab","name":"Acme Lab"}],"box":{"label":"old"}}';;
esac; done"#,
        );
        let (runner, seen) = (Runner::default(), Seen::default());
        std::thread::scope(|s| {
            s.spawn(|| runner.run_once(&cfg, &addon_of(&cfg), &seen));
            seen.wait("notice");
            let view = runner.view().unwrap();
            let [project] = &view.places[0].projects.as_ref().unwrap()[..] else {
                panic!("{view:?}")
            };
            assert_eq!(
                (&*project.name, project.repositories.len()),
                ("Web shop", 1)
            );
            assert_eq!(
                view.places[0].sandboxes[0].project_id.as_deref(),
                Some("p1")
            );
            assert_eq!(view.project("lab/p1"), Some(project));
            assert!(view.project("/lab/p1").is_none() && view.project("bare/p1").is_none());

            let mut form = PlaceProjectForm {
                place: "lab".into(),
                id: "0b0e".into(),
                name: "taken".into(),
                repositories: vec![PlaceProjectRepository {
                    address: "https://dana:s3cret@git.example.test/a/b".into(),
                    branch: Some("main".into()),
                }],
                agent: None,
                image: None,
                values: Default::default(),
                picks: Default::default(),
                from: None,
                home_volume: None,
            };
            let taken = Fault::Refused("Another one has this name.".into());
            assert_eq!(form.make(&runner), Err(taken));
            form.name = " ".into();
            assert!(form.make(&runner).is_err());
            form.name = "Shop".into();
            form.repositories[0].address = "/Users/dana/shop".into();
            assert!(form.make(&runner).is_err(), "only on this computer");
            form.repositories.clear();
            let volume = |home_of: &str| -> nanosb_protocol::VolumeInfo {
                serde_json::from_value(serde_json::json!({ "name": "shop", "home_of": home_of }))
                    .unwrap()
            };
            let home = |of: &str| PlaceHome::of(&runner, "lab", "/no/shop", &[volume(of)]);
            assert_eq!(home("/no/other"), Ok(None));
            let its = home("/no/shop").unwrap().unwrap();
            assert_eq!(
                (&*its.volume, its.can, &*its.about),
                ("shop", true, "Moves")
            );
            form.home_volume = Some(its.volume);
            assert_eq!(form.make(&runner), Ok("p2".into()));
            seen.wait("show old");
            let lab = runner.view().unwrap().places.remove(0);
            assert_eq!(lab.projects_old.as_deref(), Some("Not reached"));
            // A place without projects takes none.
            form.place = "bare".into();
            assert!(form.make(&runner).is_err());
            let asked = std::fs::read_to_string(cfg.home.join("asked")).unwrap();
            assert_eq!(asked.matches("project_new").count(), 2);
            assert!(asked.contains("0b0e") && !asked.contains("s3cret"));
            runner.lock().to = None;
        });
    }

    #[test]
    fn a_places_project_is_changed_and_deleted_as_it_was_seen() {
        let tmp = tempfile::tempdir().unwrap();
        let cfg = cfg(
            tmp.path(),
            r#"echo '{"is":"ready","format":1}'
echo '{"is":"view","places":[{"id":"lab","name":"Acme Lab"}]}'
echo '{"is":"projects","place":"lab","list":[{"id":"p1","name":"Shop","revision":"3","repositories":[]}]}'
echo '{"is":"notice","title":"Listed"}'
while read -r line; do id=$(echo "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
echo "$line" >> "$NANOSB_HOME/asked"
case "$line" in
*project_form*'"project":null'*) echo "{\"is\":\"answer\",\"id\":$id,\"ok\":{\"agents\":[\"claude\",\"../x\"],\"name\":null,\"fields\":[{\"id\":\"size\",\"label\":\"Size\",\"kind\":\"choice\",\"choices\":[{\"value\":\"\",\"label\":\"Any\"}],\"value\":\"\"},{\"id\":\"x\",\"label\":\"X\",\"kind\":\"later\"}]}}";;
*project_form*) echo "{\"is\":\"answer\",\"id\":$id,\"ok\":{\"name\":\"Shop\",\"revision\":\"3\",\"agent\":\"custom\",\"image\":\"ghcr.io/acme/tools:1\",\"repositories\":[{\"address\":\"https://example.test/a/b\",\"branch\":\"main\"}],\"agents\":[],\"fields\":[],\"gets\":[{\"kind\":\"skills\",\"entries\":[{\"id\":\"a1\",\"name\":\"deploy\",\"about\":null,\"given\":null,\"on\":true,\"slot\":null,\"held\":\"All get it.\"}]},{\"kind\":\"later\",\"entries\":[]}]}}";;
*'"revision":"2"'*) echo "{\"is\":\"answer\",\"id\":$id,\"error\":\"It was changed.\",\"changed\":true}";;
*project_change*'"picks":{}'*) ;;
*project_change*) echo "{\"is\":\"answer\",\"id\":$id,\"ok\":{}}"; echo '{"is":"projects","place":"lab","list":[{"id":"p1","name":"Store","revision":"4","repositories":[]}]}';;
*project_delete*) echo "{\"is\":\"answer\",\"id\":$id,\"ok\":{}}"; echo '{"is":"projects","place":"lab","list":[]}';;
esac; done"#,
        );
        let (runner, seen) = (Runner::default(), Seen::default());
        std::thread::scope(|s| {
            s.spawn(|| runner.run_once(&cfg, &addon_of(&cfg), &seen));
            seen.wait("notice");
            let new = PlaceProjectSheet::of(&runner, "lab", None).unwrap();
            assert_eq!((&*new.name, &new.revision), ("", &None));
            assert_eq!((new.agents, new.fields.len()), (vec!["claude".into()], 1));
            let now = PlaceProjectSheet::of(&runner, "lab", Some("p1")).unwrap();
            assert_eq!((&*now.name, now.revision.as_deref()), ("Shop", Some("3")));
            assert_eq!(now.repositories[0].branch.as_deref(), Some("main"));
            assert_eq!(now.image.as_deref(), Some("ghcr.io/acme/tools:1"));
            assert_eq!(now.gets.len(), 1);
            let held = now.gets[0].entries[0].held.as_deref();
            assert_eq!(held, Some("All get it."));

            let form = PlaceProjectForm {
                place: "lab".into(),
                id: "p1".into(),
                name: "Store".into(),
                repositories: Vec::new(),
                agent: Some("claude".into()),
                image: None,
                values: [("size".to_string(), AddOnValue::Text("2x4096".into()))].into(),
                picks: [("a1".to_string(), true)].into(),
                from: None,
                home_volume: None,
            };
            let late = || Fault::Changed("It was changed.".into());
            assert_eq!(form.change(&runner, "2"), Err(late()));
            assert_eq!(delete(&runner, "lab", "p1", "2"), Err(late()));
            form.change(&runner, "3").unwrap();
            // It shows once the change is done.
            let name = |v: &AddOnView| v.project("lab/p1").map(|p| p.name.clone());
            assert_eq!(name(&runner.view().unwrap()).as_deref(), Some("Store"));
            delete(&runner, "lab", "p1", "4").unwrap();
            assert_eq!(name(&runner.view().unwrap()), None);
            let asked = std::fs::read_to_string(cfg.home.join("asked")).unwrap();
            assert!(asked.contains(r#""agent":"claude""#) && asked.contains("2x4096"));
            runner.lock().to = None;
        });
    }

    #[test]
    fn a_place_that_comes_back_starts_empty() {
        let tmp = tempfile::tempdir().unwrap();
        let cfg = cfg(
            tmp.path(),
            r#"echo '{"is":"ready","format":1}'
echo '{"is":"view","places":[{"id":"lab","name":"Acme Lab"},{"id":"lab","name":"Twice"}]}'
echo '{"is":"sandboxes","place":"lab","list":[{"id":"a1","name":"one","state":"running"},{"id":"a1","name":"twice","state":"running"}]}'
echo '{"is":"view","places":[{"id":"lab","name":"Acme Lab"}],"box":{"label":"first"}}'
while read -r line; do case "$line" in *true*) break;; esac; done
echo '{"is":"view"}'
echo '{"is":"view","places":[{"id":"lab","name":"Acme Lab"}],"box":{"label":"second"}}'
cat > /dev/null"#,
        );
        let (runner, seen) = (Runner::default(), Seen::default());
        std::thread::scope(|s| {
            s.spawn(|| runner.run_once(&cfg, &addon_of(&cfg), &seen));
            seen.wait("show first");
            let places = runner.view().unwrap().places;
            assert_eq!((places.len(), places[0].sandboxes.len()), (1, 1));
            runner.focus(true);
            seen.wait("show second");
            assert!(runner.view().unwrap().places[0].sandboxes.is_empty());
            runner.lock().to = None;
        });
    }

    #[test]
    fn a_sandboxs_terminal_is_the_program_once_more() {
        let tmp = tempfile::tempdir().unwrap();
        let cfg = cfg(
            tmp.path(),
            r#"if [ "$3" = terminal ]; then
  if [ "$5" = a3 ]; then exec yes '{"is":"live"}'; fi
  echo "$*" >> "$NANOSB_HOME/asked"
  echo '{"is":"live"}'; echo '{"is":"dance"}'
  while read -r line; do echo "$line" >> "$NANOSB_HOME/asked"
  case "$line" in *Ynll*) echo '{"is":"end","code":3}'; exit;; *aGk*) echo '{"is":"data","b64":"aGk="}';; esac; done
  echo left >> "$NANOSB_HOME/asked"; exit
fi
echo '{"is":"ready","format":1}'
echo '{"is":"view","places":[{"id":"lab","name":"Acme Lab"}]}'
echo '{"is":"sandboxes","place":"lab","list":[{"id":"a1","name":"one","state":"running","can":["terminal","shell"]},{"id":"a3","name":"three","state":"running","can":["terminal"]},{"id":"a2","name":"two","state":"stopped"}]}'
echo '{"is":"view","places":[{"id":"lab","name":"Acme Lab"}],"box":{"label":"ready"}}'
cat > /dev/null"#,
        );
        let (runner, seen) = (Runner::default(), Seen::default());
        let terminals = Terminals::default();
        let size = AddOnTerminalSize { cols: 80, rows: 24 };
        std::thread::scope(|s| {
            s.spawn(|| runner.run_once(&cfg, &addon_of(&cfg), &seen));
            seen.wait("show ready");
            let open_for = |page: u32, sandbox: &str, what: AddOnTerminalOf| {
                let (to, events) = channel();
                let show = move |event| drop(to.send(event));
                let id = terminals.open(&runner, &cfg, page, ("lab", sandbox, &what), size, show);
                id.map(|id| (id, events))
            };
            let open = |sandbox: &str| open_for(terminals.page(), sandbox, AddOnTerminalOf::Agent);
            let next = |events: &Receiver<_>| events.recv_timeout(Duration::from_secs(10)).unwrap();
            assert!(matches!(open("a2"), Err(Fault::Refused(_))), "not offered");
            assert!(runner.act("lab", "a1", AddOnAct::Terminal).is_err());

            let (id, events) = open("a1").unwrap();
            assert_eq!(next(&events), AddOnTerminalEvent::Live);
            assert!(terminals.input(id, "aGk="));
            assert!(
                matches!(next(&events), AddOnTerminalEvent::Data { b64, replayed: false } if b64 == "aGk=")
            );
            assert!(terminals.input(id, "Ynll"));
            let end = AddOnTerminalEvent::End {
                code: Some(3),
                error: None,
            };
            assert_eq!(next(&events), end);
            assert!(!terminals.input(id, "aGk="), "it is over");

            let (id, events) = open("a1").unwrap();
            assert_eq!(next(&events), AddOnTerminalEvent::Live);
            terminals.close(id);
            assert!(matches!(next(&events), AddOnTerminalEvent::End { .. }));
            let asked = std::fs::read_to_string(cfg.home.join("asked")).unwrap();
            assert!(asked.starts_with("--format 1 terminal lab a1\n"), "{asked}");
            assert!(asked.contains(r#""cols":80"#) && asked.ends_with("left\n"));

            // A shell is asked for by name, and only where there is one.
            let shell = |sandbox: &str| open_for(terminals.page(), sandbox, AddOnTerminalOf::Shell);
            assert!(matches!(shell("a3"), Err(Fault::Refused(_))));
            let (id, events) = shell("a1").unwrap();
            assert_eq!(next(&events), AddOnTerminalEvent::Live);
            terminals.close(id);
            let asked = std::fs::read_to_string(cfg.home.join("asked")).unwrap();
            assert!(asked.contains("terminal lab a1 shell\n"), "{asked}");

            // So is another conversation, by an id that can be no option.
            let session = |id: &str| {
                let id = Some(id.to_string());
                open_for(terminals.page(), "a1", AddOnTerminalOf::Session { id })
            };
            assert!(matches!(session("--home"), Err(Fault::Refused(_))));
            let (id, events) = session("0f-1a").unwrap();
            assert_eq!(next(&events), AddOnTerminalEvent::Live);
            terminals.close(id);
            let asked = std::fs::read_to_string(cfg.home.join("asked")).unwrap();
            assert!(asked.contains("terminal lab a1 session 0f-1a\n"), "{asked}");

            // One that never stops talking is ended all the same.
            let (id, events) = open("a3").unwrap();
            assert_eq!(next(&events), AddOnTerminalEvent::Live);
            terminals.close(id);
            while !matches!(next(&events), AddOnTerminalEvent::End { .. }) {}

            // Its place left the view, as after signing out: closed at once, by the app itself.
            let (id, events) = open("a1").unwrap();
            assert_eq!(next(&events), AddOnTerminalEvent::Live);
            terminals.keep(runner.view().as_ref());
            assert!(terminals.input(id, "aGk="), "its place is still there");
            let mut signed_out = runner.view().unwrap();
            signed_out.places.clear();
            terminals.keep(Some(&signed_out));
            assert!(!terminals.input(id, "aGk="));
            while !matches!(next(&events), AddOnTerminalEvent::End { .. }) {}

            // The page was loaded again while its terminal was opening.
            let page = terminals.page();
            let (_, events) = open("a1").unwrap();
            terminals.close_all();
            while !matches!(next(&events), AddOnTerminalEvent::End { .. }) {}
            assert!(open_for(page, "a1", AddOnTerminalOf::Agent).is_err());

            // The limit holds for closed ones that have not ended yet.
            let mut all = Vec::new();
            while let Ok((id, events)) = open("a3") {
                terminals.close(id);
                all.push(events);
            }
            assert!(all.len() >= 8, "{}", all.len());
            runner.lock().to = None;
        });
    }

    #[test]
    fn a_projects_image_waits_for_its_page_and_only_a_place_with_images_gets_one() {
        let tmp = tempfile::tempdir().unwrap();
        let cfg = cfg(
            tmp.path(),
            r#"echo '{"is":"ready","format":1}'
echo '{"is":"view","places":[{"id":"lab","name":"Acme Lab","images":true},{"id":"old","name":"Old"}]}'
echo '{"is":"projects","place":"lab","list":[]}'; echo '{"is":"projects","place":"old","list":[]}'
echo '{"is":"notice","title":"Listed"}'
while read -r line; do id=$(echo "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
echo "$line" >> "$NANOSB_HOME/asked"
case "$line" in
*image_check*) echo "{\"is\":\"answer\",\"id\":$id,\"ok\":{\"good\":false,\"text\":\"Needs a login\",\"login\":true}}";;
*project_new*) echo '{"is":"open","page":"https://example.test/confirm"}'; echo "{\"is\":\"progress\",\"id\":$id,\"text\":\"Waiting\"}"
  echo "{\"is\":\"answer\",\"id\":$id,\"ok\":{\"id\":\"p2\"}}"; echo '{"is":"projects","place":"lab","list":[{"id":"p2","name":"Shop","agent":"custom","repositories":[]}]}';;
esac; done"#,
        );
        let (runner, seen) = (Runner::default(), Seen::default());
        std::thread::scope(|s| {
            s.spawn(|| runner.run_once(&cfg, &addon_of(&cfg), &seen));
            seen.wait("notice");
            runner.focus(true);
            let check = |place, image| crate::addon_images::check(&runner, place, image);
            let said = check("lab", " ghcr.io/acme/tools:1 ").unwrap();
            assert_eq!(
                (said.good, said.login, &*said.text),
                (false, true, "Needs a login")
            );
            assert!(check("lab", "a b").is_err() && check("old", "a").is_err());
            let form = |place: &str, image: &str| PlaceProjectForm {
                place: place.into(),
                id: "0b0e".into(),
                name: "Shop".into(),
                repositories: Vec::new(),
                agent: Some("custom".into()),
                image: Some(image.into()),
                values: Default::default(),
                picks: Default::default(),
                from: None,
                home_volume: None,
            };
            assert!(form("old", "a").make(&runner).is_err());
            assert!(form("lab", " ").make(&runner).is_err());
            assert_eq!(
                form("lab", "ghcr.io/acme/tools:1").make(&runner),
                Ok("p2".into())
            );
            seen.wait("open https://example.test/confirm");
            let asked = std::fs::read_to_string(cfg.home.join("asked")).unwrap();
            assert_eq!(
                (
                    asked.matches("project_new").count(),
                    asked.matches("image_check").count()
                ),
                (1, 1)
            );
            runner.lock().to = None;
        });
    }
}
