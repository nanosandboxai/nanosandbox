use super::*;
use crate::commands::pty::{session_delete, session_list, PaneCommand, PANE_COMMAND_FILE};
use std::cell::RefCell;

const AT: &str = "/home/developer/.claude/projects/-home-developer-shop";
const TALK: &str = r#"{"type":"user","message":{"role":"user","content":"fix the login"}}"#;

/// A sandbox with the conversations of one Claude project.
#[derive(Default)]
struct Sandbox(RefCell<HashMap<String, String>>);

impl Guest for Sandbox {
    fn run(&self, _: &str, _: usize) -> Result<String, String> {
        let files = self.0.borrow();
        let lines = files.iter().map(|(name, text)| {
            let size = text.len();
            format!("{size}|1798452000|2026-12-28 10:00:00.0 +0000|{size}|1|./{name}.jsonl\n")
        });
        Ok(format!("STORE\n{}END\n", lines.collect::<String>()))
    }

    fn read(&self, path: &str, offset: u64, len: u64) -> Result<Vec<u8>, String> {
        let files = self.0.borrow();
        let text = &files[name(path)].as_bytes()[offset as usize..];
        Ok(text[..text.len().min(len as usize)].to_vec())
    }

    fn remove(&self, path: &str) -> Result<(), String> {
        let gone = self.0.borrow_mut().remove(name(path));
        gone.map(drop).ok_or("no such file".into())
    }
}

fn name(path: &str) -> &str {
    let name = path.strip_prefix(AT).unwrap().strip_prefix('/').unwrap();
    name.strip_suffix(".jsonl").unwrap()
}

/// The folder of a Claude sandbox with its conversations in the home volume, or not.
fn sandbox(in_home: bool) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let mut home = sandbox::Mount::bind("/v/shop/disk.raw", "/home/developer");
    home.volume = Some("shop".into());
    if in_home {
        home.on_top = vec![".claude/projects".into()];
    }
    let config = serde_json::json!({ "workdir": "/home/developer/shop", "mounts": [home] });
    std::fs::write(dir.path().join("config.json"), config.to_string()).unwrap();
    let pane = PaneCommand {
        program: "claude".into(),
        args: vec![],
    };
    let pane = serde_json::to_string(&pane).unwrap();
    std::fs::write(dir.path().join(PANE_COMMAND_FILE), pane).unwrap();
    dir
}

#[test]
fn conversations_in_the_home_are_listed_and_deleted_through_the_sandbox() {
    let dir = sandbox(true);
    let guest = Sandbox::default();
    for id in ["one", "two"] {
        guest.0.borrow_mut().insert(id.into(), TALK.into());
    }
    let copies = Copies::default();
    let read = |f: &mut dyn FnMut(&mut Place<'_>)| {
        let agent = AgentType::Claude;
        copies.read_from(&guest, agent, dir.path(), Extent::All, |at| f(at))
    };
    let ids = |list: &crate::sessions::SessionList| -> Vec<String> {
        list.sessions.iter().map(|s| s.id.clone()).collect()
    };
    read(&mut |at| {
        let list = session_list(Some("claude"), false, dir.path(), at, None, None);
        assert!(list.readable && list.can_delete);
        assert_eq!(ids(&list), ["one", "two"]);
        assert_eq!(list.sessions[0].title, "fix the login");
    })
    .unwrap();
    read(&mut |at| {
        let cache = Mutex::default();
        let after = session_delete(Some("claude"), false, dir.path(), at, None, "one", &cache);
        assert_eq!(ids(&after.unwrap()), ["two"]);
    })
    .unwrap();
    assert_eq!(guest.0.borrow().len(), 1);
    // Nothing of them is in the sandbox's own folder, and the copy goes with its pane.
    assert!(!dir.path().join("state").exists());
    let mut copy = PathBuf::new();
    read(&mut |at| copy = at.dir.into()).unwrap();
    assert!(copy.exists());
    copies.retain(|_| false);
    assert!(!copy.exists());
}

/// Only a sandbox whose home has them is asked, and one that does not run says so.
#[test]
fn a_sandbox_is_read_where_its_conversations_are() {
    let copies = Copies::default();
    let read = |dir: &Path, agent: &str| {
        copies.read(agent, dir, Extent::All, |at| (at.dir == dir, at.copied))
    };
    let old = sandbox(false);
    assert_eq!(read(old.path(), "claude"), Ok((true, false)));
    let new = sandbox(true);
    let e = read(new.path(), "claude").unwrap_err();
    assert_eq!(e, nanosb_host::conversations::NOT_RUNNING);
    // A pane with a shell has none.
    assert_eq!(read(new.path(), ""), Ok((true, false)));
}

#[test]
fn a_pane_is_told_of_once_its_conversations_change() {
    let panes = |ids: &[u32]| -> Vec<(u32, String, PathBuf)> {
        let pane = |id: &u32| (*id, "claude".to_string(), PathBuf::from(format!("/s/{id}")));
        ids.iter().map(pane).collect()
    };
    let said = RefCell::new(Ok("a".to_string()));
    let ask = |_: &str, dir: &Path| match dir.ends_with("1") {
        true => said.borrow().clone(),
        false => Ok("same".into()),
    };
    let mut asked = Asked::default();
    assert!(asked.changed(&panes(&[1, 2]), &ask).is_empty());
    assert!(asked.changed(&panes(&[1, 2]), &ask).is_empty());
    *said.borrow_mut() = Err("it is busy".into());
    assert!(asked.changed(&panes(&[1, 2]), &ask).is_empty());
    *said.borrow_mut() = Ok("b".into());
    assert_eq!(asked.changed(&panes(&[1, 2]), &ask), [1]);
    // One that was closed is not known any more.
    asked.changed(&panes(&[2]), &ask);
    *said.borrow_mut() = Ok("c".into());
    assert!(asked.changed(&panes(&[1, 2]), &ask).is_empty());
}
