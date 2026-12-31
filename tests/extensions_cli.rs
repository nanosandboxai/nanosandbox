//! `nanosb` starts the programs of installed extensions, and only those.
#![cfg(unix)]

use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Command, Output};

fn write(path: &Path, text: &str, mode: u32) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
}

/// A home with an extension whose program says how it was started.
fn home() -> tempfile::TempDir {
    let home = tempfile::tempdir().unwrap();
    let one = home.path().join("extensions/one");
    let text = r#"{"format":1,"program":"say","commands":[
        {"name":"hello","about":"Say hello"},{"name":"ps","about":"Not this one"}]}"#;
    write(&one.join("extension.json"), text, 0o644);
    let script = "#!/bin/sh\necho \"said: $*\"\necho \"by: $NANOSB_BINARY_PATH\"\ncat\nexit 7\n";
    write(&one.join("say"), script, 0o755);
    for folder in ["extensions", "extensions/one"] {
        let open = std::fs::Permissions::from_mode(0o755);
        std::fs::set_permissions(home.path().join(folder), open).unwrap();
    }
    home
}

fn nanosb(home: &Path, args: &[&str]) -> (Option<i32>, String, String) {
    let mut command = Command::new(env!("CARGO_BIN_EXE_nanosb"));
    command
        .env("NANOSB_HOME", home)
        .env_remove("NANOSB_BINARY_PATH");
    let Output {
        status,
        stdout,
        stderr,
    } = command.args(args).output().unwrap();
    let text = |b| String::from_utf8(b).unwrap();
    (status.code(), text(stdout), text(stderr))
}

#[test]
fn a_command_of_an_extension_is_started() {
    let home = home();
    let by = env!("CARGO_BIN_EXE_nanosb");
    let (code, out, err) = nanosb(home.path(), &["hello", "--format", "a b", "-h"]);
    assert_eq!((code, &*err), (Some(7), ""));
    assert_eq!(out, format!("said: hello --format a b -h\nby: {by}\n"));
    let (code, out, _) = nanosb(home.path(), &["help", "hello"]);
    assert_eq!(code, Some(7));
    assert!(out.starts_with("said: hello --help\n"), "{out}");
}

#[test]
fn the_help_lists_it_and_a_command_of_nanosb_stays() {
    let home = home();
    let (code, out, _) = nanosb(home.path(), &["--help"]);
    assert_eq!(code, Some(0));
    assert!(
        out.contains("Commands of extensions:\n  hello  Say hello\n"),
        "{out}"
    );
    assert!(!out.contains("Not this one"), "{out}");
    let (code, out, _) = nanosb(home.path(), &["ps"]);
    assert_eq!(code, Some(0));
    assert!(!out.contains("said:"), "{out}");
}

#[test]
fn without_one_nothing_is_different() {
    let home = tempfile::tempdir().unwrap();
    let (code, _, err) = nanosb(home.path(), &["hello"]);
    assert_eq!(code, Some(2));
    assert!(
        err.starts_with("error: unrecognized subcommand 'hello'"),
        "{err}"
    );
    let (_, out, _) = nanosb(home.path(), &["--help"]);
    assert!(!out.contains("extension"), "{out}");
}

#[test]
fn one_that_others_can_change_is_not_started() {
    let home = home();
    let program = home.path().join("extensions/one/say");
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o777)).unwrap();
    let (code, out, err) = nanosb(home.path(), &["hello"]);
    assert_eq!((code, &*out), (Some(2), ""));
    assert!(
        err.contains("The extension one is not used: others can change"),
        "{err}"
    );
    assert!(err.contains("unrecognized subcommand 'hello'"), "{err}");
}

/// A program of that name on the `PATH` or in the current folder is not started.
#[test]
fn nothing_else_is_looked_for() {
    let home = tempfile::tempdir().unwrap();
    let elsewhere = tempfile::tempdir().unwrap();
    for name in ["hello", "nanosb-hello"] {
        write(
            &elsewhere.path().join(name),
            "#!/bin/sh\necho said\n",
            0o755,
        );
    }
    let mut command = Command::new(env!("CARGO_BIN_EXE_nanosb"));
    command.env("NANOSB_HOME", home.path()).arg("hello");
    command
        .env("PATH", elsewhere.path())
        .current_dir(elsewhere.path());
    let out = command.output().unwrap();
    assert_eq!((out.status.code(), &*out.stdout), (Some(2), &b""[..]));
}
