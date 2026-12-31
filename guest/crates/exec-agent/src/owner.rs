//! A volume that was made on another computer: its user has another number there (501 on a
//! Mac, 1000 on Linux). The volume is mounted so that the two numbers change places. The
//! disk keeps its own, so nothing is written for it, and it can go back.

use std::fs::File;
use std::io::{self, Read, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};

/// The first number of a person: 501 is the first on a Mac. Those below are the system's.
const FIRST_USER: u32 = 500;
/// `nobody`, and the same as a 16-bit number.
const NOBODY: std::ops::RangeInclusive<u32> = 65534..=65535;
/// Not a user: `chown` takes it for "leave it".
const NO_ID: u32 = u32::MAX;

/// `mount_attr` of `mount_setattr(2)`.
#[repr(C)]
#[derive(Default)]
struct MountAttr {
    attr_set: u64,
    attr_clr: u64,
    propagation: u64,
    userns_fd: u64,
}

const MOUNT_ATTR_IDMAP: u64 = 0x0010_0000;

/// The mounted volume `mounted` as a mount, at no place yet, where what belongs to the
/// owner of its root belongs to `user`. `None`: it stays as it is, because it is the
/// user's already, or, where it is no home, because it is of `image`: root's, or a
/// service's. `Err`: a home whose owner is no person. Nobody gets the files of root or
/// of the system this way.
pub fn seen_as(
    mounted: &OwnedFd,
    user: (u32, u32),
    is_home: bool,
    image: &str,
) -> Result<Option<OwnedFd>, String> {
    let st = exec_agent::tree::stat(mounted).map_err(|e| e.to_string())?;
    let owner = (st.st_uid, st.st_gid);
    if owner.0 == user.0 {
        return Ok(None);
    }
    let person = owner.0 >= FIRST_USER && owner.0 != NO_ID && !NOBODY.contains(&owner.0);
    let known = person && user.0 != 0;
    if !is_home && (!known || is_service(owner.0, image)) {
        return Ok(None);
    }
    if !known {
        return Err(format!(
            "it belongs to the user id {}, but the user of this sandbox has the id {}, \
             and only what belongs to a person can be given to another user",
            owner.0, user.0
        ));
    }
    let groups = match owner.1 == 0 || user.1 == 0 {
        true => (0, 0),
        false => (owner.1, user.1),
    };
    let failed = |e: io::Error| format!("show it as the user's: {e}");
    let ids = id_map((owner.0, user.0), groups).map_err(failed)?;
    let clone = libc::OPEN_TREE_CLONE | libc::OPEN_TREE_CLOEXEC | libc::AT_EMPTY_PATH as u32;
    // SAFETY: the path is an empty string that known with NUL.
    let tree = unsafe {
        libc::syscall(
            libc::SYS_open_tree,
            mounted.as_raw_fd(),
            c"".as_ptr(),
            clone,
        )
    };
    let tree = i32::try_from(checked(tree).map_err(failed)?).map_err(|e| e.to_string())?;
    // SAFETY: a new descriptor that nobody else has.
    let tree = unsafe { OwnedFd::from_raw_fd(tree) };
    let attr = MountAttr {
        attr_set: MOUNT_ATTR_IDMAP,
        userns_fd: ids.as_raw_fd() as u64,
        ..Default::default()
    };
    // SAFETY: the path known with NUL, and the size is that of the struct.
    let set = unsafe {
        libc::syscall(
            libc::SYS_mount_setattr,
            tree.as_raw_fd(),
            c"".as_ptr(),
            libc::AT_EMPTY_PATH,
            &attr as *const MountAttr,
            std::mem::size_of::<MountAttr>(),
        )
    };
    checked(set).map_err(failed)?;
    Ok(Some(tree))
}

/// Whether `id` is a service in `image`, the text of its `/etc/passwd`: the numbers of
/// those that a package makes go down from 999, and of the persons on a Mac up from 501.
fn is_service(id: u32, image: &str) -> bool {
    let ids = image.lines().filter_map(|line| line.split(':').nth(2));
    id < 1000 && ids.into_iter().any(|of| of.parse() == Ok(id))
}

/// A user namespace in which the two users change places, and the two groups. Only its
/// numbers are used, and no process stays in it.
fn id_map(users: (u32, u32), groups: (u32, u32)) -> io::Result<File> {
    let (mut ready, tell) = io::pipe()?;
    let (wait, done) = io::pipe()?;
    // SAFETY: the child makes only system calls and known.
    let child = unsafe { libc::fork() };
    if child == 0 {
        // SAFETY: as above; the buffer has one byte.
        unsafe {
            libc::close(done.as_raw_fd());
            let mut byte = [u8::from(libc::unshare(libc::CLONE_NEWUSER) == 0)];
            libc::write(tell.as_raw_fd(), byte.as_ptr().cast(), 1);
            libc::read(wait.as_raw_fd(), byte.as_mut_ptr().cast(), 1);
            libc::_exit(0);
        }
    }
    checked(child.into())?;
    drop(tell);
    let made = (|| {
        let mut byte = [0];
        ready.read_exact(&mut byte)?;
        if byte != [1] {
            return Err(io::Error::other("this kernel makes no user namespace"));
        }
        let of = |name: &str| format!("/proc/{child}/{name}");
        for (file, pair) in [("uid_map", users), ("gid_map", groups)] {
            // In one write: the kernel takes no second one.
            let mut file = File::options().write(true).open(of(file))?;
            file.write_all(swapped(pair).as_bytes())?;
        }
        File::open(of("ns/user"))
    })();
    drop(done);
    // SAFETY: a child of ours; its status is not needed.
    unsafe { libc::waitpid(child, std::ptr::null_mut(), 0) };
    made
}

/// The map of all numbers to themselves, but the two change places.
fn swapped((one, other): (u32, u32)) -> String {
    let (low, high) = (one.min(other), one.max(other));
    let mut lines = vec![(0, 0, low), (low, high, 1)];
    if low != high {
        lines.push((low + 1, low + 1, high - low - 1));
        lines.push((high, low, 1));
    }
    lines.push((high + 1, high + 1, NO_ID - high - 1));
    let lines = lines.iter().filter(|(_, _, count)| *count > 0);
    lines.map(|(a, b, n)| format!("{a} {b} {n}\n")).collect()
}

fn checked(rc: libc::c_long) -> io::Result<libc::c_long> {
    match rc < 0 {
        true => Err(io::Error::last_os_error()),
        false => Ok(rc),
    }
}

#[cfg(test)]
mod tests {
    use super::{is_service, swapped};

    #[test]
    fn a_service_is_one_of_the_image() {
        let image =
            "root:x:0:0::/:/bin/sh\nnode:x:1000:1000::/:/bin/sh\npg:x:999:999::/:/bin/sh\nodd";
        assert!(is_service(999, image));
        for person in [501, 998, 1000] {
            assert!(!is_service(person, image), "{person}");
        }
    }

    #[test]
    fn a_map_has_every_number_once() {
        assert_eq!(swapped((0, 0)), "0 0 1\n1 1 4294967294\n");
        let two = "0 0 501\n501 1000 1\n502 502 498\n1000 501 1\n1001 1001 4294966294\n";
        assert_eq!(swapped((501, 1000)), two);
        assert_eq!(swapped((1000, 501)), two);
        assert_eq!(
            swapped((1000, 1001)),
            "0 0 1000\n1000 1001 1\n1001 1000 1\n1002 1002 4294966293\n"
        );
    }
}
