//! What root prepares for the workload user before anything runs: the home,
//! the directories of mounts and the working directory. See `tree` for how a
//! path is walked.

use std::io;
use std::path::Path;

use exec_agent::fs_ids::FsIds;
use exec_agent::tree::{chown_at, stat, stat_at, Found, InTheWay, Tree, Want};

/// Make the user's home: created when missing, and the user's unless the image
/// ships it.
pub fn make_home(tree: &mut Tree, home: &Path) -> io::Result<()> {
    let found = tree.make(home, Want::Dir, InTheWay::MoveAside, &mut |_, _, _, _| {
        Ok(())
    })?;
    let Some(user) = tree.user.clone() else {
        return Ok(());
    };
    if let Some((dir, name)) = &found.at {
        let roots = stat(&found.fd)?.st_uid == 0 && tree.is_ours(&found.path);
        if tree.on_disk(dir)? && (found.created || roots) {
            chown_at(dir, name, user.uid, user.gid)?;
        }
    }
    if let Some(u) = &mut tree.user {
        u.home = Some(found.path);
    }
    Ok(())
}

/// Walk to `path`, creating what is missing. Inside the home, what is created
/// is the user's, and so is a folder an earlier boot made as root. In a share
/// no owner is changed.
pub fn make(tree: &Tree, path: &Path, want: Want, in_the_way: InTheWay) -> io::Result<Found> {
    let home = tree
        .user
        .as_ref()
        .and_then(|u| Some((u, u.home.as_deref()?)));
    tree.make(path, want, in_the_way, &mut |dir, name, real, created| {
        let Some((user, _)) = home.filter(|(_, h)| real.starts_with(h) && real != *h) else {
            return Ok(());
        };
        if !tree.on_disk(dir)? {
            return Ok(());
        }
        let give = created || {
            let st = stat_at(dir, name)?;
            // Not a share mounted here already: that has its own owners.
            st.st_uid == 0 && st.st_dev == stat(dir)?.st_dev && tree.is_ours(real)
        };
        if give {
            chown_at(dir, name, user.uid, user.gid)?;
        }
        Ok(())
    })
}

/// Make and enter the working directory. An existing one is entered as the
/// user, so a link there leads nowhere that user may not go.
pub fn enter_workdir(tree: &Tree, dir: &Path) -> io::Result<()> {
    if let Some(u) = &tree.user {
        let as_user = FsIds::enter(Some((u.uid, u.gid)))
            .map_err(io::Error::other)
            .and_then(|_ids| std::env::set_current_dir(dir));
        if as_user.is_ok() {
            return Ok(());
        }
    }
    let found = make(tree, dir, Want::Dir, InTheWay::Refuse)?;
    if let (true, Some(u), Some((at, name))) = (found.created, &tree.user, &found.at) {
        if tree.on_disk(at)? {
            chown_at(at, name, u.uid, u.gid)?;
        }
    }
    std::env::set_current_dir(found.proc_path())
}
