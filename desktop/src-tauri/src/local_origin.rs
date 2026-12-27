//! An `origin` that is a folder on this computer.
//!
//! Git takes a path or a `file://` address for one. A push to it works, but not
//! to one in a folder that a sandbox has or had ([`refuse`]): what is there is
//! that sandbox's to write.

use std::path::{Component, Path, PathBuf};

use nanosb_platform::fs::path_file_id;

/// `origin`, as the settings of the repository at `tree` have it, for another
/// repository: git means `../app.git` from the one it runs in.
pub fn for_another(origin: &str, tree: &Path) -> String {
    let first = Path::new(origin).components().next();
    match first {
        Some(Component::ParentDir | Component::CurDir) => {
            plain(&tree.join(origin)).to_string_lossy().into_owned()
        }
        _ => origin.to_string(),
    }
}

/// `path` without `.` and `..`, by its text alone: nothing in a folder on the
/// way can make it another one.
fn plain(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            part => out.push(part),
        }
    }
    out
}

/// The folder that git takes `address` for in the repository at `base`; `None`:
/// it is on another computer, or for a program of the user's.
fn folder_of(address: &str, base: &Path, windows: bool) -> Option<PathBuf> {
    let drive = |s: &str| {
        let b = s.as_bytes();
        windows && b.len() > 1 && b[0].is_ascii_alphabetic() && b[1] == b':'
    };
    if let Some(rest) = address.strip_prefix("file://") {
        let rest = decoded(rest);
        let path = match rest.strip_prefix('/') {
            Some(at) if drive(at) => at.to_string(),
            Some(_) => rest,
            None if drive(&rest) => rest,
            None => format!("//{rest}"),
        };
        return Some(base.join(path));
    }
    // A colon before the first slash is a host's, or a scheme's.
    let slash = |c: char| c == '/' || (windows && c == '\\');
    let first = address.split(slash).next().unwrap_or_default();
    (drive(address) || !first.contains(':')).then(|| base.join(address))
}

/// `%41` is `A`.
fn decoded(text: &str) -> String {
    let b = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        let hex = |at: usize| b.get(at).and_then(|c| (*c as char).to_digit(16));
        match (b[i], hex(i + 1), hex(i + 2)) {
            (b'%', Some(a), Some(c)) => {
                out.push((a * 16 + c) as u8);
                i += 3;
            }
            (c, ..) => {
                out.push(c);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Where `path` really is, as far as it is there.
fn real(path: &Path) -> PathBuf {
    let known = path
        .ancestors()
        .find_map(|a| Some((a, a.canonicalize().ok()?)));
    let at = match known {
        Some((a, real)) => real.join(path.strip_prefix(a).unwrap_or(Path::new(""))),
        None => path.to_path_buf(),
    };
    nanosb_platform::path::simplify(&at)
}

/// Whether one of the two is in the other, whatever they are called.
fn overlap(a: &Path, b: &Path) -> bool {
    let within = |inner: &Path, outer: &Path| {
        let id = path_file_id(outer).ok();
        inner.starts_with(outer)
            || (id.is_some() && inner.ancestors().any(|p| path_file_id(p).ok() == id))
    };
    within(a, b) || within(b, a)
}

/// Which of `folders` the repository at `path`, or something that git uses of it,
/// is in.
fn had<'a>(path: &Path, folders: &'a [PathBuf]) -> Option<&'a PathBuf> {
    let one = |place: &Path| folders.iter().find(|f| overlap(place, f));
    // Git tries the name with `.git` after it too.
    let mut longer = path.as_os_str().to_owned();
    longer.push(".git");
    [path.to_path_buf(), longer.into()].iter().find_map(|at| {
        one(&plain(at)).or_else(|| one(&real(at))).or_else(|| {
            let used = sandbox::user_repo::folders_of(at);
            used.iter().find_map(|p| one(&real(p)))
        })
    })
}

/// Why nothing is pushed to one of `addresses` from the repository at `base`:
/// it is in one of `folders`, which sandboxes have or had.
pub fn refuse(addresses: &[String], base: &Path, folders: &[PathBuf]) -> Result<(), String> {
    let folders: Vec<PathBuf> = folders.iter().map(|f| real(f)).collect();
    for address in addresses {
        let at = folder_of(address, base, cfg!(windows));
        if let Some(folder) = at.and_then(|at| had(&at, &folders)) {
            return Err(format!(
                "{} is in a folder that a sandbox has or had ({}), so the app does not push to it. Push from the project's folder yourself",
                crate::pull_request::without_secrets(address),
                folder.display()
            ));
        }
    }
    Ok(())
}

/// Every folder that a sandbox has or had, as far as it is known: of the app's
/// sandboxes, and of those of the command line and the terminal app that are
/// still there. `Err`: it can't be read.
pub fn folders_of_sandboxes(desktop: &Path) -> Result<Vec<PathBuf>, String> {
    let home = nanosb_host::supervisor::nanosb_home();
    let sandboxes = nanosb_host::supervisor::sandboxes_root();
    let mut out = crate::folder_first::folders_of_all(desktop)?;
    for text in nanosb_host::clone_ops::sandbox_config_texts(&sandboxes) {
        shared_in(&text, &mut out);
    }
    out.extend(sandbox::project::clones_roots());
    out.extend([sandboxes, home.join("volumes")]);
    Ok(out)
}

/// The host folders that a sandbox's saved configs, `text`, share for writing.
fn shared_in(text: &str, out: &mut Vec<PathBuf>) {
    use serde_json::Value;
    // (One JSON document after the other, some as text in another one.)
    let all = serde_json::Deserializer::from_str(text).into_iter::<Value>();
    let mut todo: Vec<Value> = all.map_while(Result::ok).collect();
    while let Some(v) = todo.pop() {
        match v {
            Value::String(s) if s.starts_with(['{', '[']) => {
                todo.extend(serde_json::from_str::<Value>(&s).ok());
            }
            Value::Array(a) => todo.extend(a),
            Value::Object(o) => {
                let path = |v: Option<&Value>| v.and_then(Value::as_str).map(PathBuf::from);
                if o.get("readonly").and_then(Value::as_bool) != Some(true) {
                    out.extend(path(o.get("host_path")).filter(|p| p.is_absolute()));
                }
                if o.get("workspace_mode").and_then(Value::as_str) == Some("shared") {
                    out.extend(path(o.get("project").and_then(|p| p.get("path"))));
                }
                todo.extend(o.into_iter().map(|(_, v)| v));
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_relative_origin_is_meant_from_its_repository() {
        let tree = Path::new(if cfg!(windows) { r"C:\u\app" } else { "/u/app" });
        let of = |o: &str| PathBuf::from(for_another(o, tree));
        let up = tree.parent().unwrap();
        assert_eq!(of("../app.git"), up.join("app.git"));
        assert_eq!(of("./../x/../app.git"), up.join("app.git"));
        // The user's settings may stand something else for these.
        for other in ["gh/acme/app", "git@host:../x", "https://h/../x", "/x/../y"] {
            assert_eq!(for_another(other, tree), other);
        }
    }

    #[test]
    fn an_address_is_a_folder_as_git_takes_it() {
        let of = |a: &str| folder_of(a, Path::new("/b"), false);
        let is = |p: &str| Some(PathBuf::from(p));
        assert_eq!(of("/a/b"), is("/a/b"));
        assert_eq!(of("../x"), is("/b/../x"));
        assert_eq!(of("a/b:c"), is("/b/a/b:c"));
        assert_eq!(of("file:///a%20b/c%2"), is("/a b/c%2"));
        assert_eq!(of("file://a/b"), is("//a/b"));
        for far in ["git@h:x/y", "h:/x", "https://h/x", "ssh://h/x", "ext::sh x"] {
            assert_eq!(of(far), None, "{far}");
        }
        let of = |a: &str| folder_of(a, Path::new(""), true);
        for (address, path) in [
            (r"C:\r\x", r"C:\r\x"),
            ("c:/r/x", "c:/r/x"),
            ("file:///C:/r/x", "C:/r/x"),
            ("file://C:/r/x", "C:/r/x"),
            (r"..\x:y", r"..\x:y"),
        ] {
            assert_eq!(of(address), is(path), "{address}");
        }
        assert_eq!(of("host:x"), None);
    }

    #[test]
    fn an_origin_in_a_sandboxs_folder_is_refused() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let theirs = root.join("Shared x");
        let app = root.join("app");
        for d in [&theirs.join("in"), &app, &root.join("sharedx")] {
            std::fs::create_dir_all(d).unwrap();
        }
        let git = |at: &Path, args: &[&str]| crate::branch_changes::tests::git(at, args);
        let init = |p: PathBuf| {
            std::fs::create_dir(&p).unwrap();
            git(&p, &["init", "-q", "--bare"]);
            p
        };
        init(theirs.join("in/r.git"));
        init(root.join("mine.git"));
        let folders = [theirs.clone()];
        let says = |a: &str| refuse(&[a.to_string()], &app, &folders);
        let slashed = |p: &Path| {
            let p = p.to_str().unwrap().replace('\\', "/");
            match cfg!(windows) {
                true => format!("/{p}"),
                false => p,
            }
        };
        let r = theirs.join("in/r.git");
        for address in [
            r.to_str().unwrap(),
            theirs.join("in/r").to_str().unwrap(),
            "../Shared x/in/r.git",
            &format!("file://{}", slashed(&r).replace(' ', "%20")),
            // Not there yet.
            theirs.join("new.git").to_str().unwrap(),
            // A folder around it.
            root.to_str().unwrap(),
        ] {
            let why = says(address).unwrap_err();
            assert!(why.contains("a sandbox has or had"), "{why}");
        }
        if root.join("SHARED X").exists() {
            says("../SHARED X/in/r.git").unwrap_err();
        }
        for fine in ["../mine.git", "../mine", "https://github.com/a/b", "h:x"] {
            assert_eq!(says(fine), Ok(()), "{fine}");
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            symlink(theirs.join("in"), root.join("link")).unwrap();
            says("../link/r.git").unwrap_err();
            // And from the folder to one that is none of its.
            symlink(root.join("mine.git"), theirs.join("out.git")).unwrap();
            says("../Shared x/out.git").unwrap_err();
            // One whose own files are elsewhere.
            let wt = init(root.join("other.git"));
            let _ = std::fs::remove_dir_all(wt.join("hooks"));
            symlink(theirs.join("in"), wt.join("hooks")).unwrap();
            says("../other.git").unwrap_err();
        }
        let hooks = theirs.join("in").display().to_string();
        git(
            &root.join("mine.git"),
            &["config", "core.hooksPath", &hooks],
        );
        says("../mine.git").unwrap_err();
    }

    #[test]
    fn what_a_config_shares_for_writing_is_found() {
        let at = |p: &str| match cfg!(windows) {
            true => format!("C:{p}"),
            false => p.to_string(),
        };
        let mounts = serde_json::json!([
            {"host_path": at("/clone"), "target": "/x", "readonly": false},
            {"host_path": at("/seen"), "target": "/y", "readonly": true},
        ]);
        let config = serde_json::json!({
            "workdir": "/", "workspace_mode": "shared", "project": {"path": at("/shared")},
            "mounts": [{"host_path": at("/data"), "container_path": "/d"}],
        });
        let isolated = serde_json::json!({
            "workspace_mode": "isolated", "project": {"path": at("/kept")},
        });
        let deploy = serde_json::json!({
            "config_json": isolated.to_string(), "extra_mounts_json": mounts.to_string(),
        });
        let mut out = Vec::new();
        shared_in(&format!("{config}{deploy}"), &mut out);
        out.sort();
        let want = ["/clone", "/data", "/shared"].map(|p| PathBuf::from(at(p)));
        assert_eq!(out, want);
    }
}
