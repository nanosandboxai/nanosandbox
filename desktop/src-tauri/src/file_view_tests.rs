use super::*;
use crate::branch_changes::tests::{at, git, project, write};

fn text(c: &FileContent) -> (&[ViewLine], bool, bool, bool) {
    match c {
        FileContent::Text {
            lines,
            whole,
            too_large,
            cut,
        } => (lines, *whole, *too_large, *cut),
        other => panic!("{other:?}"),
    }
}

fn shown(lines: &[ViewLine]) -> Vec<(Option<u32>, Option<u32>, &str, &str)> {
    lines
        .iter()
        .map(|l| (l.old, l.new, &*l.kind, &*l.text))
        .collect()
}

#[test]
fn the_whole_file_has_its_old_and_new_numbers() {
    let (_t, _source, clone, _) = project();
    let lines: String = (1..=20).map(|n| format!("{n}\n")).collect();
    write(&clone, "a.txt", &lines);
    git(&clone, &["commit", "-qam", "ten"]);
    let base = git(&clone, &["rev-parse", "HEAD"]);
    let changed = lines.replacen("2\n", "two\n", 1).replace("\n19\n", "\n");
    write(&clone, "a.txt", &changed);
    let git = crate::commands::workspace::open_clone(&at(&clone)).unwrap();
    let whole = git_diff(At::Clone(&git), &base, "a.txt", true).unwrap();
    let (lines, is_whole, ..) = text(&whole);
    assert!(is_whole);
    assert_eq!(lines.len(), 21, "{:?}", shown(lines));
    assert_eq!(
        shown(&lines[..3]),
        [
            (Some(1), Some(1), " ", "1"),
            (Some(2), None, "-", "2"),
            (None, Some(2), "+", "two"),
        ]
    );
    assert_eq!(
        shown(&lines[19..]),
        [(Some(19), None, "-", "19"), (Some(20), Some(19), " ", "20")]
    );
    let changes = git_diff(At::Clone(&git), &base, "a.txt", false).unwrap();
    let (lines, is_whole, ..) = text(&changes);
    assert!(!is_whole);
    let kinds: String = lines.iter().map(|l| l.kind.as_str()).collect();
    assert_eq!(kinds, " -+   @   - ");
}

#[test]
fn a_large_file_opens_on_its_changes() {
    let (_t, _source, clone, _) = project();
    let big: String = (0..30_000).map(|n| format!("line {n}\n")).collect();
    write(&clone, "big.txt", &big);
    git(&clone, &["add", "-A"]);
    git(&clone, &["commit", "-qm", "big"]);
    let base = git(&clone, &["rev-parse", "HEAD"]);
    write(&clone, "big.txt", &big.replace("line 5\n", "five\n"));
    let git = crate::commands::workspace::open_clone(&at(&clone)).unwrap();
    let view = git_diff(At::Clone(&git), &base, "big.txt", true).unwrap();
    let (lines, whole, too_large, _) = text(&view);
    assert!(!whole && too_large);
    assert!(lines.len() < 20, "{}", lines.len());
}

#[test]
fn pictures_are_known_by_their_first_bytes_and_svg_is_none() {
    let png = b"\\x89PNG\r\n\x1a\n....";
    let png = [&b"\x89PNG\r\n\x1a\n"[..], &png[..]].concat();
    assert!(
        matches!(not_text(&png, Some(10)), FileContent::Picture { ref mime, .. } if mime == "image/png")
    );
    let webp = b"RIFF\0\0\0\0WEBPVP8 ";
    assert!(matches!(not_text(webp, None), FileContent::Picture { .. }));
    let svg = b"<svg xmlns='http://www.w3.org/2000/svg'><script/></svg>";
    assert!(matches!(
        bytes_as('+', 60, Some(svg.to_vec())),
        FileContent::Text { .. }
    ));
    let big = not_text(&png, Some(MAX_PICTURE + 1));
    assert!(matches!(big, FileContent::Binary { .. }), "{big:?}");
    let other = not_text(b"\0\x01\x02", Some(3));
    assert_eq!(
        other,
        FileContent::Binary {
            what: "Binary file".into(),
            size: Some(3)
        }
    );
}

#[test]
fn a_picture_up_to_its_own_limit_and_text_up_to_five_mb() {
    let t = tempfile::tempdir().unwrap();
    let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
    png.resize(7 << 20, 1);
    std::fs::write(t.path().join("big.png"), &png).unwrap();
    std::fs::write(t.path().join("big.txt"), "x\n".repeat(3 << 20)).unwrap();
    let (size, bytes) = read_file(t.path(), "big.png", MAX_READ).unwrap();
    assert!(matches!(
        bytes_as('+', size, bytes),
        FileContent::Picture { .. }
    ));
    let (size, bytes) = read_file(t.path(), "big.txt", MAX_READ).unwrap();
    assert_eq!(
        bytes_as('+', size, bytes),
        FileContent::Nothing {
            why: "It is too large to show (6 MB).".into()
        }
    );
}

#[test]
fn a_tracked_check_takes_the_path_literally() {
    let (_t, _source, clone, _) = project();
    // Windows has no file named `*`; the check is the same without it.
    if cfg!(unix) {
        write(&clone, "*", "new\n");
    }
    let git = crate::commands::workspace::open_clone(&at(&clone)).unwrap();
    let tracked = crate::branch_changes::git_out(
        At::Clone(&git),
        &["ls-files", "--error-unmatch", "--", "*"],
    );
    assert_eq!(tracked, None, "a.txt is tracked, a file named * is not");
}

#[cfg(unix)]
#[test]
fn a_file_is_read_by_handle_never_through_a_link() {
    let t = tempfile::tempdir().unwrap();
    write(t.path(), "real/secret", "s\n");
    std::fs::create_dir(t.path().join("work")).unwrap();
    std::os::unix::fs::symlink(t.path().join("real"), t.path().join("work/dir")).unwrap();
    std::os::unix::fs::symlink(t.path().join("real/secret"), t.path().join("work/f")).unwrap();
    for rel in ["dir/secret", "f", "../real/secret"] {
        assert!(
            read_file(&t.path().join("work"), rel, 100).is_err(),
            "{rel}"
        );
    }
}
