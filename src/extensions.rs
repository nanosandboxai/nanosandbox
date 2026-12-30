//! Commands of installed extensions (`docs/extensions.md`): `nanosb <command>` starts the
//! program of the extension that has it, as `git` and `cargo` do. An extension is a folder
//! in `extensions` of the home. Nothing is looked for on the `PATH` or in the current
//! folder, a command of `nanosb` itself always wins, and only files that nobody but the
//! user (or root) can change are used.

use std::collections::btree_map::{BTreeMap, Entry};
use std::ffi::OsString;
use std::io::Read;
use std::path::{Path, PathBuf};

use serde::Deserialize;

/// The folder of the extensions in the home, and what describes one of them.
const FOLDER: &str = "extensions";
const DESCRIPTION: &str = "extension.json";
/// The only format there is.
const FORMAT: u32 = 1;
const LONGEST_DESCRIPTION: u64 = 64 * 1024;

#[derive(Deserialize)]
struct Description {
    /// The name of a file beside this one.
    program: String,
    commands: Vec<Described>,
}

#[derive(Deserialize)]
struct Described {
    name: String,
    about: String,
}

/// A command of an extension.
#[derive(Debug, PartialEq, Eq)]
struct Command {
    program: PathBuf,
    about: String,
}

/// What is installed.
#[derive(Debug, Default)]
struct Installed {
    commands: BTreeMap<String, Command>,
    /// What is not used, and why.
    refused: Vec<String>,
}

/// Start the extension that has the command which was typed, and end with its exit code.
/// This returns when it is a command of `nanosb`, one of `own`, or nobody's.
pub fn run_if_asked(own: &[String]) {
    let mut args = std::env::args_os().skip(1);
    let Some(mut command) = args.next() else {
        return;
    };
    let mut args: Vec<OsString> = args.collect();
    // `nanosb help <command>`.
    if command == "help" && !args.is_empty() {
        command = args.remove(0);
        args.insert(0, "--help".into());
    }
    let Some(command) = command.to_str().filter(|c| is_name(c)) else {
        return;
    };
    if own.iter().any(|o| o == command) {
        return;
    }
    let installed = Installed::find(&nanosb_platform::sys::nanosb_home(), own);
    let Some(found) = installed.commands.get(command) else {
        installed.refused.iter().for_each(|r| eprintln!("{r}"));
        return;
    };
    let mut started = std::process::Command::new(&found.program);
    started.arg(command).args(args);
    // So that it uses this `nanosb`, and no other one.
    if std::env::var_os("NANOSB_BINARY_PATH").is_none_or(|p| p.is_empty()) {
        if let Ok(this) = std::env::current_exe() {
            started.env("NANOSB_BINARY_PATH", this);
        }
    }
    #[cfg(unix)]
    let failed = std::os::unix::process::CommandExt::exec(&mut started);
    #[cfg(not(unix))]
    let failed = match started.status() {
        Ok(status) => std::process::exit(status.code().unwrap_or(1)),
        Err(e) => e,
    };
    eprintln!("Error: start {}: {failed}", found.program.display());
    std::process::exit(126);
}

/// `cli` with the commands of the extensions in its help, when that is asked for.
pub fn in_help(cli: clap::Command, own: &[String]) -> clap::Command {
    let first = std::env::args().nth(1);
    if !matches!(first.as_deref(), Some("-h" | "--help" | "help")) {
        return cli;
    }
    match Installed::find(&nanosb_platform::sys::nanosb_home(), own).text() {
        text if text.is_empty() => cli,
        text => cli.after_help(text),
    }
}

/// A name of an extension or of a command: no path, no option, nothing hidden.
fn is_name(text: &str) -> bool {
    text.starts_with(|c: char| c.is_ascii_lowercase())
        && text
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

impl Installed {
    fn find(home: &Path, own: &[String]) -> Installed {
        let mut found = Installed::default();
        // The home itself may be behind a link: whoever set it up chose that.
        let Ok(home) = home.canonicalize() else {
            return found;
        };
        let folder = home.join(FOLDER);
        if folder.symlink_metadata().is_err() {
            return found;
        }
        if let Err(why) = only_ours(&home, true).and_then(|()| only_ours(&folder, true)) {
            found.refused.push(format!("No extension is used: {why}"));
            return found;
        }
        let mut names: Vec<_> = std::fs::read_dir(&folder)
            .into_iter()
            .flatten()
            .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
            .filter(|name| is_name(name))
            .collect();
        names.sort();
        let mut twice = Vec::new();
        for name in names {
            let mut refuse = |why: String| {
                found
                    .refused
                    .push(format!("The extension {name} is not used: {why}"));
            };
            let (program, commands) = match read(&folder.join(&name)) {
                Ok(read) => read,
                Err(why) => {
                    refuse(why);
                    continue;
                }
            };
            for Described { name, about } in commands {
                if own.contains(&name) {
                    refuse(format!("nanosb has the command '{name}' itself"));
                    continue;
                }
                match found.commands.entry(name) {
                    Entry::Occupied(one) => {
                        let name = one.key();
                        refuse(format!("another extension has the command '{name}' too"));
                        twice.push(name.clone());
                    }
                    Entry::Vacant(place) => {
                        let program = program.clone();
                        let about = about.chars().filter(|c| !c.is_control()).collect();
                        place.insert(Command { program, about });
                    }
                }
            }
        }
        // Neither of the two: the user cannot know which one it would be.
        twice.iter().for_each(|name| {
            found.commands.remove(name);
        });
        found
    }

    /// For the end of the help.
    fn text(&self) -> String {
        let wide = self.commands.keys().map(String::len).max().unwrap_or(0);
        let commands = self.commands.iter();
        let mut lines: Vec<_> = commands
            .map(|(name, c)| format!("  {name:wide$}  {}", c.about))
            .collect();
        if !lines.is_empty() {
            lines.insert(0, "Commands of extensions:".into());
        }
        lines.extend(self.refused.iter().cloned());
        lines.join("\n")
    }
}

/// The program and the commands of the extension in `folder`.
fn read(folder: &Path) -> Result<(PathBuf, Vec<Described>), String> {
    only_ours(folder, true)?;
    let path = folder.join(DESCRIPTION);
    only_ours(&path, false)?;
    let failed = |e: &dyn std::fmt::Display| format!("{}: {e}", path.display());
    let mut text = String::new();
    std::fs::File::open(&path)
        .and_then(|file| file.take(LONGEST_DESCRIPTION).read_to_string(&mut text))
        .map_err(|e| failed(&e))?;
    let described: serde_json::Value = serde_json::from_str(&text).map_err(|e| failed(&e))?;
    if described["format"] != FORMAT {
        return Err("it is made for another version of nanosb".into());
    }
    let read: Description = serde_json::from_value(described).map_err(|e| failed(&e))?;
    if Path::new(&read.program).file_name() != Some(read.program.as_ref()) {
        return Err(format!("its program {:?} is not a file name", read.program));
    }
    if let Some(odd) = read.commands.iter().find(|c| !is_name(&c.name)) {
        return Err(format!("{:?} is no name of a command", odd.name));
    }
    let program = folder.join(&read.program);
    only_ours(&program, false)?;
    Ok((program, read.commands))
}

/// `Err` unless `path` is a real folder or file, no link, which belongs to this user or to
/// root, and which nobody else can change.
#[cfg(unix)]
fn only_ours(path: &Path, is_folder: bool) -> Result<(), String> {
    // SAFETY: it never fails.
    only_of(path, is_folder, unsafe { libc::geteuid() })
}

#[cfg(unix)]
fn only_of(path: &Path, is_folder: bool, user: u32) -> Result<(), String> {
    use std::os::unix::fs::MetadataExt;
    let is = kind(path, is_folder)?;
    let shown = path.display();
    if ![0, user].contains(&is.uid()) {
        return Err(format!("{shown} belongs to another user"));
    }
    if is.mode() & 0o022 != 0 {
        return Err(format!(
            "others can change {shown}. To end that: chmod go-w '{shown}'"
        ));
    }
    Ok(())
}

/// On Windows the profile of the user is closed to others, and what lies in it too.
#[cfg(windows)]
fn only_ours(path: &Path, is_folder: bool) -> Result<(), String> {
    kind(path, is_folder)?;
    let profile = std::env::var_os("USERPROFILE").map(PathBuf::from);
    let profile = profile.and_then(|p| p.canonicalize().ok());
    match profile.is_some_and(|p| path.starts_with(p)) {
        true => Ok(()),
        false => Err(format!("{} is not in your profile", path.display())),
    }
}

/// What is at `path` itself: a folder, or a file.
fn kind(path: &Path, is_folder: bool) -> Result<std::fs::Metadata, String> {
    let shown = path.display();
    let is = path
        .symlink_metadata()
        .map_err(|e| format!("{shown}: {e}"))?;
    match (is.is_symlink(), is_folder) {
        (true, _) => Err(format!("{shown} is a link")),
        (_, true) if !is.is_dir() => Err(format!("{shown} is no folder")),
        (_, false) if !is.is_file() => Err(format!("{shown} is no file")),
        _ => Ok(is),
    }
}

#[cfg(all(test, unix))]
mod tests {
    use std::os::unix::fs::{symlink, PermissionsExt};

    use super::*;

    fn mode(path: &Path, mode: u32) {
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
    }

    /// A home with the extension `name`, which has `commands`, and its folder.
    fn install(home: &Path, name: &str, program: &str, commands: &[&str]) -> PathBuf {
        let folder = home.join(FOLDER).join(name);
        std::fs::create_dir_all(&folder).unwrap();
        let commands = commands.iter();
        let commands: Vec<_> = commands
            .map(|c| serde_json::json!({ "name": c, "about": format!("About\x1b[2J {c}") }))
            .collect();
        let text = serde_json::json!({ "format": 1, "program": program, "commands": commands });
        std::fs::write(folder.join(DESCRIPTION), text.to_string()).unwrap();
        std::fs::write(folder.join("run"), "#!/bin/sh\n").unwrap();
        for private in [home, &home.join(FOLDER), &folder] {
            mode(private, 0o755);
        }
        mode(&folder.join(DESCRIPTION), 0o644);
        mode(&folder.join("run"), 0o755);
        folder
    }

    fn find(home: &Path) -> Installed {
        Installed::find(home, &["run".into(), "pull".into()])
    }

    fn names(found: &Installed) -> Vec<&str> {
        found.commands.keys().map(String::as_str).collect()
    }

    #[test]
    fn an_extension_adds_its_commands() {
        let home = tempfile::tempdir().unwrap();
        assert_eq!(find(home.path()).text(), "", "none is installed");
        install(home.path(), "one", "run", &["hello", "good-bye"]);
        let found = find(home.path());
        assert_eq!(names(&found), ["good-bye", "hello"]);
        let folder = home.path().canonicalize().unwrap().join("extensions/one");
        assert_eq!(found.commands["hello"].program, folder.join("run"));
        // Nothing of it moves the cursor of the terminal.
        assert_eq!(
            found.text(),
            "Commands of extensions:\n  good-bye  About[2J good-bye\n  hello     About[2J hello"
        );
    }

    #[test]
    fn a_command_of_nanosb_wins_and_two_of_one_name_are_nobodys() {
        let home = tempfile::tempdir().unwrap();
        install(home.path(), "one", "run", &["pull", "same", "mine"]);
        install(home.path(), "two", "run", &["same", "other"]);
        let found = find(home.path());
        assert_eq!(names(&found), ["mine", "other"]);
        assert_eq!(found.refused.len(), 2, "{:?}", found.refused);
        assert!(found.refused[0].contains("'pull' itself"), "{found:?}");
        assert!(found.refused[1].contains("'same' too"), "{found:?}");
    }

    /// `change` makes the extension one that is not used, because of `why`.
    fn refused(why: &str, change: impl Fn(&Path, &Path)) {
        let home = tempfile::tempdir().unwrap();
        let folder = install(home.path(), "one", "run", &["hello"]);
        change(home.path(), &folder);
        let found = find(home.path());
        assert_eq!(names(&found), [""; 0], "{why}");
        assert_eq!(found.refused.len(), 1, "{why}: {found:?}");
        assert!(found.refused[0].contains(why), "{why}: {found:?}");
    }

    #[test]
    fn what_others_can_change_is_not_used() {
        for at in ["", "extensions", "extensions/one", "extensions/one/run"] {
            for open in [0o775, 0o757] {
                refused("others can change", |home, _| mode(&home.join(at), open));
            }
        }
        refused("others can change", |_, one| {
            mode(&one.join(DESCRIPTION), 0o666)
        });
    }

    #[test]
    fn a_link_is_not_followed() {
        let elsewhere = tempfile::tempdir().unwrap();
        install(elsewhere.path(), "one", "run", &["hello"]);
        for at in ["", "one", "one/run", "one/extension.json"] {
            refused("is a link", |home, _| {
                let place = home.join(FOLDER).join(at);
                let place = place.components().collect::<PathBuf>();
                std::fs::rename(&place, home.join("moved")).unwrap();
                symlink(elsewhere.path().join(FOLDER).join(at), &place).unwrap();
            });
        }
    }

    #[test]
    fn a_file_of_another_user_is_not_used() {
        let home = tempfile::tempdir().unwrap();
        let program = install(home.path(), "one", "run", &["hello"]).join("run");
        // SAFETY: it never fails.
        let me = unsafe { libc::geteuid() };
        assert_eq!(only_of(&program, false, me), Ok(()));
        let e = only_of(&program, false, me + 1);
        // (Root's own is anybody's to use.)
        assert_eq!(e.is_err(), me != 0);
        assert_eq!(only_of(Path::new("/"), true, me), Ok(()), "root's");
    }

    #[test]
    fn a_name_is_no_path() {
        let elsewhere = tempfile::tempdir().unwrap();
        let outside = install(elsewhere.path(), "one", "run", &["hello"]).join("run");
        let outside = outside.to_str().unwrap();
        for program in ["../one/run", "./run", "run/", "..", "", outside] {
            refused("is not a file name", |home, _| {
                install(home, "one", program, &["hello"]);
            });
        }
        for command in ["../x", "a/b", "--help", "", "-x", "Hello", "a b", ".x"] {
            refused("is no name of a command", |home, _| {
                install(home, "one", "run", &[command]);
            });
        }
        refused("no file", |home, _| {
            install(home, "one", DESCRIPTION, &["hello"]);
            std::fs::remove_file(home.join("extensions/one/extension.json")).unwrap();
            std::fs::create_dir(home.join("extensions/one/extension.json")).unwrap();
        });
        // A folder that is not named as one is not looked at.
        let home = tempfile::tempdir().unwrap();
        install(home.path(), ".hidden", "run", &["hello"]);
        assert_eq!(find(home.path()).text(), "");
    }

    #[test]
    fn a_description_that_cannot_be_read_is_refused() {
        let write = |text: &'static str| {
            move |_: &Path, one: &Path| std::fs::write(one.join(DESCRIPTION), text).unwrap()
        };
        refused("another version", write(r#"{"format":2}"#));
        refused("another version", write("{}"));
        refused("missing field", write(r#"{"format":1,"program":"run"}"#));
        refused("extension.json", write("no json"));
        refused("extension.json", |_, one| {
            std::fs::remove_file(one.join(DESCRIPTION)).unwrap()
        });
    }
}
