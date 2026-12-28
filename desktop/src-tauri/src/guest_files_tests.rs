use super::*;

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn answer(names: &[&[u8]], sizes: &[&str], small: &[&[u8]], lines: &[&str]) -> String {
    let list = |n: &[&[u8]]| {
        let mut out = Vec::new();
        for name in n {
            out.extend_from_slice(name);
            out.push(0);
        }
        hex(&out)
    };
    format!(
        "HOME {}\nWALK 0 120\nNEW {}\nSIZES\n{}\nSMALL {}\nLINES\n{}\nEND\n",
        hex(b"/home/developer"),
        list(names),
        sizes.join("\n"),
        list(small),
        lines.join("\n")
    )
}

#[test]
fn two_folders_and_loose_files_are_three_groups() {
    let out = answer(
        &[b"./todo-app/README.md", b"./notes.txt", b"./api/main.rs"],
        &["34.1", "5.1", "900.1"],
        &[b"./todo-app/README.md", b"./notes.txt", b"./api/main.rs"],
        &["3", "1", "40"],
    );
    let l = parse(&out).unwrap();
    assert_eq!(l.home, "/home/developer");
    assert!(!l.partial);
    let g = groups(&l);
    let names: Vec<_> = g.iter().map(|g| (&*g.repo, &*g.name, g.added)).collect();
    assert_eq!(
        names,
        [
            ("api", "api", 40),
            ("todo-app", "todo-app", 3),
            (".", "Other files", 1)
        ]
    );
    assert_eq!(g[1].files[0].path, "todo-app/README.md");
    assert!(g.iter().all(|g| g.kind == RepoKind::Guest));
}

#[test]
fn odd_names_come_back_as_they_were_or_are_left_out() {
    let nl: &[u8] = b"./a\nb.txt";
    let latin1: &[u8] = b"./caf\xe9.txt";
    let up: &[u8] = b"./../etc/passwd";
    let empty: &[u8] = b"./a//b";
    let hook: &[u8] = b"./myproj/.git/hooks/pre-commit";
    let dot: &[u8] = b"./.config/x";
    let out = answer(
        &[nl, latin1, up, empty, hook, dot],
        &["1.1", "1.1", "1.1", "1.1", "1.1", "1.1"],
        &[nl],
        &["7"],
    );
    let l = parse(&out).unwrap();
    assert_eq!(l.files.len(), 1);
    assert_eq!(l.files[0].path, "a\nb.txt");
    assert_eq!(l.files[0].lines, Some(7));
    assert_eq!(l.refused, 5);
    assert!(!accepts(b"/etc/passwd") && !accepts(b".") && !accepts(b"./"));
}

#[test]
fn counts_that_do_not_line_up_are_dropped() {
    // One file went away between the listing and the counts.
    let out = answer(&[b"./a", b"./b"], &["1.1"], &[b"./a", b"./b"], &["2"]);
    let l = parse(&out).unwrap();
    assert_eq!(l.files.len(), 2);
    assert!(l
        .files
        .iter()
        .all(|f| f.size.is_none() && f.lines.is_none()));
}

#[test]
fn a_cut_walk_or_too_many_files_is_partial() {
    let out = answer(&[b"./a"], &["1.1"], &[], &[]).replace("WALK 0 120", "WALK 124 120");
    assert!(parse(&out).unwrap().partial);
    let many: Vec<Vec<u8>> = (0..MAX_FILES + 3)
        .map(|n| format!("./f{n}").into_bytes())
        .collect();
    let refs: Vec<&[u8]> = many.iter().map(Vec::as_slice).collect();
    let sizes: Vec<&str> = refs.iter().map(|_| "1.1").collect();
    let l = parse(&answer(&refs, &sizes, &[], &[])).unwrap();
    assert!(l.partial && l.files.len() == MAX_FILES);
    assert!(groups(&l).iter().all(|g| g.truncated));
}

#[test]
fn an_answer_that_is_cut_short_or_damaged_is_refused() {
    let out = answer(&[b"./a"], &["1.1"], &[], &[]);
    assert!(parse(out.trim_end_matches("END\n")).is_err());
    assert!(parse(&out.replace("NEW 2e2f6100", "NEW 2e2f61z")).is_err());
    assert!(parse("NOHOME\n").is_err());
    // A home that is not a path.
    let rel = out.replace(&hex(b"/home/developer"), &hex(b"home"));
    assert!(parse(&rel).is_err());
}

#[test]
fn a_name_cut_by_the_walk_limit_is_not_listed() {
    let mut out = answer(&[b"./a"], &["1.1"], &[], &[]);
    // `./a\0./b` cut after `./b` (no NUL): only `a`.
    out = out.replace(
        &format!("NEW {}", hex(b"./a\0")),
        &format!("NEW {}", hex(b"./a\0./b")),
    );
    let l = parse(&out).unwrap();
    assert_eq!(l.files.iter().map(|f| &*f.path).collect::<Vec<_>>(), ["a"]);
}

#[cfg(unix)]
#[test]
fn the_script_lists_what_changed_with_a_real_shell() {
    use std::process::Command;
    let t = tempfile::tempdir().unwrap();
    let home = t.path();
    std::fs::create_dir_all(home.join("todo-app/src")).unwrap();
    std::fs::write(home.join("todo-app/src/App.jsx"), "a\nb\n").unwrap();
    std::fs::write(home.join("notes.txt"), "x").unwrap();
    std::fs::write(home.join("odd\nname.txt"), "1\n2\n3\n").unwrap();
    std::fs::create_dir_all(home.join(".claude")).unwrap();
    std::fs::write(home.join(".claude/settings.json"), "{}").unwrap();
    std::fs::create_dir_all(home.join("node_modules/x")).unwrap();
    std::fs::write(home.join("node_modules/x/i.js"), "1").unwrap();
    std::os::unix::fs::symlink("/etc/hosts", home.join("link")).unwrap();
    std::fs::write(home.join("big.bin"), vec![b'a'; 2 << 20]).unwrap();
    let out = Command::new("sh")
        .arg("-c")
        .arg(script(60))
        .env("HOME", home)
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    let l = parse(&text).unwrap_or_else(|e| panic!("{e}: {text}"));
    let got: Vec<_> = l.files.iter().map(|f| (f.path.as_str(), f.lines)).collect();
    assert_eq!(
        got,
        [
            ("big.bin", None),
            ("notes.txt", Some(1)),
            ("odd\nname.txt", Some(3)),
            ("todo-app/src/App.jsx", Some(2))
        ],
        "{text}"
    );
    assert_eq!(l.files[0].size, Some(2 << 20));
    assert!(l.files[0].mtime.unwrap() > 1_700_000_000);
}

#[test]
fn an_answer_past_its_limit_stops_the_reading() {
    let mut chunks = 0;
    let e = capped(
        |sink| {
            for _ in 0..10 {
                chunks += 1;
                if !sink(&"x".repeat(1 << 20)) {
                    break;
                }
            }
            Ok(())
        },
        8 << 20,
    )
    .unwrap_err();
    assert!(e.contains("larger than 8 MB"), "{e}");
    assert_eq!(chunks, 9, "it stopped at once");
    let ok = capped(
        |sink| {
            sink("a");
            sink("b");
            Ok(())
        },
        8,
    );
    assert_eq!(ok.unwrap(), "ab");
}

#[test]
fn one_listing_of_a_sandbox_at_a_time() {
    let first = one_listing("sb-one").unwrap();
    assert!(one_listing("sb-one").is_none());
    assert!(one_listing("sb-two").is_some());
    drop(first);
    assert!(one_listing("sb-one").is_some());
}

#[test]
fn a_second_ask_waits_for_the_running_listing_and_shares_its_answer() {
    let one = one_listing("sb-wait").unwrap();
    let asker = std::thread::spawn(|| answer_of_the_running_one("sb-wait"));
    std::thread::sleep(Duration::from_millis(150));
    assert!(!asker.is_finished(), "it waits");
    let listing = Listing {
        home: "/home/dev".into(),
        files: Vec::new(),
        partial: false,
        refused: 0,
    };
    LAST.lock()
        .unwrap()
        .insert("sb-wait".into(), listing.clone());
    drop(one);
    assert_eq!(asker.join().unwrap().unwrap(), listing);
}

#[cfg(unix)]
use std::path::Path;

/// [`write_script`] run with `sh` in a folder, `text` on its stdin: its exit
/// code and output.
#[cfg(unix)]
fn save_with_sh(target: &Path, text: &str, expect: Option<&str>) -> (i32, String) {
    use std::io::Write;
    let script = write_script(&target.display().to_string(), text, expect);
    let mut child = std::process::Command::new("sh")
        .args(["-c", &script])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    // The bytes and then more, as a stream that does not end would: the
    // script reads only its own.
    let mut stdin = child.stdin.take().unwrap();
    // (One that refuses may end before it has read them: its exit and its words count.)
    if let Err(e) = stdin.write_all(text.as_bytes()) {
        assert_eq!(e.kind(), std::io::ErrorKind::BrokenPipe, "{e}");
    }
    let _ = stdin.write_all(b"not part of it");
    drop(stdin);
    let out = child.wait_with_output().unwrap();
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout).into_owned(),
    )
}

#[cfg(unix)]
fn temps(dir: &Path) -> Vec<String> {
    std::fs::read_dir(dir)
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.starts_with(crate::edit_file::SAVE_PREFIX))
        .collect()
}

#[cfg(unix)]
#[test]
fn the_guest_save_replaces_only_what_was_opened() {
    use std::os::unix::fs::PermissionsExt;
    let sha = |t: &str| crate::skill_store::sha256_hex(t.as_bytes());
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("it's here");
    std::fs::create_dir(&dir).unwrap();
    let target = dir.join("a b.txt");
    std::fs::write(&target, "agent\n").unwrap();
    std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o750)).unwrap();

    // Changed since it was opened: exit 3, nothing replaced, no temp left.
    let (code, out) = save_with_sh(&target, "mine\n", Some(&sha("old\n")));
    assert_eq!((code, out.trim()), (SAVE_CHANGED, "changed"));
    assert_eq!(std::fs::read_to_string(&target).unwrap(), "agent\n");
    assert!(temps(&dir).is_empty());

    // As opened: replaced, its mode kept.
    let text = "mine é\n'quoted' $HOME `x`\n";
    let (code, _) = save_with_sh(&target, text, Some(&sha("agent\n")));
    assert_eq!(code, 0);
    assert_eq!(std::fs::read_to_string(&target).unwrap(), text);
    let mode = std::fs::metadata(&target).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o750);
    assert!(temps(&dir).is_empty());

    // Whatever it holds.
    let (code, _) = save_with_sh(&target, "forced\n", None);
    assert_eq!(code, 0);
    assert_eq!(std::fs::read_to_string(&target).unwrap(), "forced\n");

    // One that is not there, opened as not there: made. Empty text too.
    let new = dir.join("new.txt");
    assert_eq!(save_with_sh(&new, "", Some("")).0, 0);
    assert_eq!(std::fs::read_to_string(&new).unwrap(), "");

    // A link is never written through.
    let outside = tmp.path().join("outside.txt");
    std::fs::write(&outside, "keep").unwrap();
    let link = dir.join("link.txt");
    std::os::unix::fs::symlink(&outside, &link).unwrap();
    let (code, _) = save_with_sh(&link, "x", None);
    assert_ne!(code, 0);
    assert_eq!(std::fs::read_to_string(&outside).unwrap(), "keep");
    assert!(temps(&dir).is_empty());
}

#[test]
fn a_hash_that_is_not_hex_is_a_bad_request_and_temp_files_are_not_listed() {
    let e = check_hash(Some("abc; rm -rf ~")).unwrap_err();
    assert_eq!(e.code, ApiErrorCode::InvalidInput);
    assert!(check_hash(Some("")).is_ok() && check_hash(None).is_ok());
    assert!(check_hash(Some("0123abcdef")).is_ok());
    assert!(!accepts(b"./notes/.nsb-save-0123456789abcdef"));
    assert!(!accepts(b"./.nsb-save-0123456789abcdef"));
}

/// A save in the guest refuses what can't be edited before it sends a byte.
#[test]
fn the_guest_save_checks_the_text_first() {
    let many = "x\n".repeat(crate::edit_file::MAX_EDIT_LINES + 1);
    let e = crate::edit_file::check_text(&many).unwrap_err();
    assert_eq!(e.code, ApiErrorCode::InvalidInput);
    let e = crate::edit_file::check_current(Some(b"\x00"), 1).unwrap_err();
    assert_eq!(e.message, crate::edit_file::CANT_EDIT);
}

#[cfg(unix)]
#[test]
fn the_guest_save_clears_old_temp_files_and_has_a_mode_without_stat() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("work");
    std::fs::create_dir(&dir).unwrap();
    let target = dir.join("a.txt");
    std::fs::write(&target, "old\n").unwrap();
    // One left by a save that was killed a while ago, one under way now.
    let stale = dir.join(".nsb-save-00000000000000aa");
    let fresh = dir.join(".nsb-save-00000000000000bb");
    std::fs::write(&stale, "x").unwrap();
    std::fs::write(&fresh, "y").unwrap();
    let ago = std::time::SystemTime::now() - std::time::Duration::from_secs(300);
    std::fs::File::options()
        .write(true)
        .open(&stale)
        .unwrap()
        .set_modified(ago)
        .unwrap();
    assert_eq!(save_with_sh(&target, "new\n", None).0, 0);
    assert!(!stale.exists() && fresh.exists());
    assert_eq!(std::fs::read_to_string(&target).unwrap(), "new\n");

    // No `stat` that works: the file is 644, never mktemp's 600.
    let bin = tmp.path().join("bin");
    std::fs::create_dir(&bin).unwrap();
    std::fs::write(bin.join("stat"), "#!/bin/sh\nexit 1\n").unwrap();
    std::fs::set_permissions(bin.join("stat"), std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o640)).unwrap();
    let path = format!(
        "{}:{}",
        bin.display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let script = write_script(&target.display().to_string(), "again\n", None);
    let out = std::process::Command::new("sh")
        .args(["-c", &script])
        .env("PATH", path)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .and_then(|mut c| {
            use std::io::Write;
            c.stdin.take().unwrap().write_all(b"again\n")?;
            c.wait_with_output()
        })
        .unwrap();
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stdout)
    );
    let mode = std::fs::metadata(&target).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o644);
    assert_eq!(std::fs::read_to_string(&target).unwrap(), "again\n");
}
