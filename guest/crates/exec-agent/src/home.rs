//! What root prepares for the workload user before anything runs: the home,
//! the directories of mounts and the working directory. See `tree` for how a
//! path is walked.

use std::io;
use std::path::{Path, PathBuf};

use exec_agent::tree::{chown_at, stat, stat_at, Found, InTheWay, Tree, Want};

/// The workload user and its home.
#[derive(Debug, Clone)]
pub struct Owner {
    pub uid: u32,
    pub gid: u32,
    /// The home's real path.
    pub home: Option<PathBuf>,
}

/// The root to prepare, and for whom.
pub struct Prep {
    pub tree: Tree,
    pub owner: Option<Owner>,
}

impl Prep {
    /// Make the user's home: created when missing, and the user's unless the
    /// image ships it.
    pub fn make_home(&mut self, home: &Path) -> io::Result<()> {
        let found = self
            .tree
            .make(home, Want::Dir, InTheWay::Replace, &mut |_, _, _, _| Ok(()))?;
        let Some(owner) = &mut self.owner else {
            return Ok(());
        };
        if let Some((dir, name)) = &found.at {
            let roots = stat(&found.fd)?.st_uid == 0 && self.tree.is_ours(&found.path);
            if found.created || roots {
                chown_at(dir, name, owner.uid, owner.gid)?;
            }
        }
        owner.home = Some(found.path);
        Ok(())
    }

    /// Walk to `path`, creating what is missing. Inside the home, what is
    /// created is the user's, and so is a folder an earlier boot made as root.
    pub fn make(&self, path: &Path, want: Want, in_the_way: InTheWay) -> io::Result<Found> {
        let home = self
            .owner
            .as_ref()
            .and_then(|o| Some((o, o.home.as_deref()?)));
        // A share mounted in the home has its own owners.
        let dev = home.and_then(|(_, h)| Some(stat(&self.tree.find_dir(h).ok()?.fd).ok()?.st_dev));
        self.tree
            .make(path, want, in_the_way, &mut |dir, name, real, created| {
                let Some((owner, _)) = home.filter(|(_, h)| real.starts_with(h) && real != *h)
                else {
                    return Ok(());
                };
                let give = created || {
                    let st = stat_at(dir, name)?;
                    st.st_uid == 0 && Some(st.st_dev) == dev && self.tree.is_ours(real)
                };
                if give {
                    chown_at(dir, name, owner.uid, owner.gid)?;
                }
                Ok(())
            })
    }

    /// Make and enter the working directory. An existing one is entered as
    /// the user, so a link there leads nowhere that user may not go.
    pub fn enter_workdir(&self, dir: &Path) -> io::Result<()> {
        if let Some(o) = &self.owner {
            let as_user = crate::identity::FsIds::enter(Some((o.uid, o.gid)))
                .map_err(io::Error::other)
                .and_then(|_ids| std::env::set_current_dir(dir));
            if as_user.is_ok() {
                return Ok(());
            }
        }
        let found = self.make(dir, Want::Dir, InTheWay::Refuse)?;
        if let (true, Some(o), Some((at, name))) = (found.created, &self.owner, &found.at) {
            chown_at(at, name, o.uid, o.gid)?;
        }
        std::env::set_current_dir(found.proc_path())
    }
}
