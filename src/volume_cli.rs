//! `nanosb volume` and `nanosb run --volume`: shared volumes
//! (`docs/decisions/shared-volumes.md`) on the command line.

use nanosb_host::capacity::format_bytes;
use nanosb_host::shared_volumes::Hold;
use nanosb_protocol::{
    CheckpointReason, MountSpec, Request, Response, SharedVolumeRef, VolumeCheckpointInfo,
    VolumeCopySpec, VolumeCreateSpec, VolumeInfo, VolumeRef, VolumeRestoreSpec, VolumeSpec,
};

use runtime::config::volume_helper::SecretFiles;

use crate::supervisor::volumes::VolumeRegistry;
use crate::volume_helper;

/// The size of a new disk when none is given, as that of a sandbox's own disk.
pub const DEFAULT_SIZE: &str = "16g";

fn sandboxes() -> std::path::PathBuf {
    nanosb_platform::sys::nanosb_home().join("sandboxes")
}

/// Do what `req` asks with the volumes of this host.
fn call(req: &Request) -> anyhow::Result<Response> {
    match crate::host_volumes::respond(&VolumeRegistry::new(), &sandboxes(), req) {
        Response::Error(e) => anyhow::bail!(e.message),
        answer => Ok(answer),
    }
}

fn volume(req: &Request) -> anyhow::Result<VolumeInfo> {
    match call(req)? {
        Response::Volume(v) => Ok(v),
        other => anyhow::bail!("unexpected answer: {other:?}"),
    }
}

pub fn create(name: &str, bytes: u64) -> anyhow::Result<VolumeInfo> {
    volume(&Request::VolumeCreate(VolumeCreateSpec {
        name: None,
        volume: VolumeSpec {
            name: name.into(),
            dir: None,
            disk_image: None,
            fstype: None,
            quota_bytes: Some(bytes),
            managed: true,
        },
    }))
}

pub fn list() -> anyhow::Result<Vec<VolumeInfo>> {
    match call(&Request::VolumeList { name: None })? {
        Response::Volumes { volumes } => Ok(volumes),
        other => anyhow::bail!("unexpected answer: {other:?}"),
    }
}

pub fn remove(name: &str) -> anyhow::Result<()> {
    call(&Request::VolumeRemove(VolumeRef {
        name: None,
        volume: name.into(),
    }))
    .map(|_| ())
}

pub fn save(name: &str) -> anyhow::Result<VolumeCheckpointInfo> {
    match call(&Request::VolumeCheckpoint(SharedVolumeRef {
        volume: name.into(),
    }))? {
        Response::VolumeCheckpoint(c) => Ok(c),
        other => anyhow::bail!("unexpected answer: {other:?}"),
    }
}

/// The saved versions, newest first.
pub fn versions(name: &str) -> anyhow::Result<Vec<VolumeCheckpointInfo>> {
    match call(&Request::VolumeCheckpoints(SharedVolumeRef {
        volume: name.into(),
    }))? {
        Response::VolumeCheckpoints { checkpoints } => Ok(checkpoints),
        other => anyhow::bail!("unexpected answer: {other:?}"),
    }
}

pub fn restore(name: &str, version: &str) -> anyhow::Result<VolumeInfo> {
    volume(&Request::VolumeRestore(VolumeRestoreSpec {
        volume: name.into(),
        checkpoint: version.into(),
    }))
}

/// Make the shared volume `new_name` from another volume. `bytes`: how large, when
/// that one is a folder or a disk image; a shared one is copied as it is.
pub fn copy(name: &str, new_name: &str, bytes: Option<u64>) -> anyhow::Result<VolumeInfo> {
    let registry = VolumeRegistry::new();
    if !registry.get(name)?.managed {
        let bytes = match bytes {
            Some(bytes) => bytes,
            None => parse_size(DEFAULT_SIZE).map_err(anyhow::Error::msg)?,
        };
        let made = volume_helper::copy_old(&registry, &sandboxes(), name, new_name, bytes)?;
        return Ok(made);
    }
    if bytes.is_some() {
        anyhow::bail!(
            "'{name}' is a shared volume, and its copy is as large: make the copy, then \
             nanosb volume grow '{new_name}' <size>"
        );
    }
    volume(&Request::VolumeCopy(VolumeCopySpec {
        volume: name.into(),
        new_name: new_name.into(),
    }))
}

pub fn grow(name: &str, bytes: u64) -> anyhow::Result<VolumeInfo> {
    Ok(volume_helper::grow(&VolumeRegistry::new(), name, bytes)?)
}

/// The files in it that look like secrets.
pub fn secrets(name: &str) -> anyhow::Result<SecretFiles> {
    let registry = VolumeRegistry::new();
    Ok(volume_helper::secrets(&registry, &sandboxes(), name)?)
}

/// Hold the volume ([`nanosb_host::shared_volumes::SharedVolume::hold`]). The reason as
/// it is shown from now on.
pub fn hold(name: &str, hold: Hold, reason: &str) -> anyhow::Result<String> {
    let volume = VolumeRegistry::new().shared(name)?;
    volume.hold(hold, reason)?;
    let held = volume.held(hold);
    held.ok_or_else(|| anyhow::anyhow!("volume '{name}' was released meanwhile"))
}

/// End the hold `only`, or all holds of a volume. Whether there was one.
pub fn release(name: &str, only: Option<Hold>) -> anyhow::Result<bool> {
    let volume = VolumeRegistry::new().shared(name)?;
    let mut was_held = false;
    for hold in [Hold::Write, Hold::Remove] {
        if only.is_none_or(|only| only == hold) {
            was_held |= volume.release(hold)?;
        }
    }
    Ok(was_held)
}

/// The holds of `v`, in words.
pub fn holds(v: &VolumeInfo) -> Vec<String> {
    let Some(disk) = v.disk_image.as_ref().filter(|_| v.managed) else {
        return Vec::new();
    };
    let disk = std::path::Path::new(disk);
    let write = runtime::config::volume_hold(disk);
    let remove = runtime::config::volume_keep(disk);
    let words = [
        write.map(|why| format!("Volume '{}' is held: {why}", v.name)),
        remove.map(|why| format!("Volume '{}' is held from being removed: {why}", v.name)),
    ];
    words.into_iter().flatten().collect()
}

/// Write the disk of a volume to a new file ([`volume_helper::export`]).
pub fn export(
    name: &str,
    version: Option<&str>,
    file: &std::path::Path,
) -> anyhow::Result<volume_helper::Exported> {
    let registry = VolumeRegistry::new();
    Ok(volume_helper::export(
        &registry,
        &sandboxes(),
        name,
        version,
        file,
    )?)
}

/// What [`secrets`] found, for a person.
pub fn secrets_text(name: &str, found: &SecretFiles) -> String {
    if found.paths.is_empty() {
        return format!(
            "No file in volume '{name}' has a name that is known for secrets. Only names \
             were looked at, not contents"
        );
    }
    let mut text = format!("These files in volume '{name}' look like secrets:");
    for path in &found.paths {
        text.push_str(&format!("\n  {path}"));
    }
    if found.more {
        text.push_str("\n  and more");
    }
    text + "\nOnly names were looked at, not contents, and nothing was changed"
}

/// What kind of volume it is, in the words of the documentation.
pub fn kind(v: &VolumeInfo) -> &'static str {
    match (v.managed, &v.disk_image) {
        (true, _) => "shared",
        (false, Some(_)) => "disk image",
        (false, None) => "folder",
    }
}

/// `4.2 MB of 16.0 GB`; a folder has no limit.
pub fn usage(v: &VolumeInfo) -> String {
    let used = format_bytes(v.used_bytes);
    match (&v.disk_image, v.quota_bytes) {
        (Some(_), Some(size)) => format!("{used} of {}", format_bytes(size)),
        _ => used,
    }
}

/// Why a version was saved, in words.
pub fn reason(c: &VolumeCheckpointInfo) -> &'static str {
    match c.reason {
        CheckpointReason::Stop => "sandbox stopped",
        CheckpointReason::Manual => "kept",
    }
}

/// The bytes of a size such as `512m`, `16g` or `1t` (powers of 1024).
pub fn parse_size(text: &str) -> Result<u64, String> {
    let bad = || format!("'{text}' is not a size: use a whole number with m, g or t, such as 16g");
    let lower = text.trim().to_ascii_lowercase();
    let (number, shift) = match lower.char_indices().last() {
        Some((n, 'm')) => (&lower[..n], 20),
        Some((n, 'g')) => (&lower[..n], 30),
        Some((n, 't')) => (&lower[..n], 40),
        _ => return Err(bad()),
    };
    let number: u64 = number.parse().map_err(|_| bad())?;
    number.checked_mul(1 << shift).ok_or_else(bad)
}

/// The mount for `NAME:/PATH` or `NAME:/PATH:ro`.
pub fn parse_attach(text: &str) -> Result<MountSpec, String> {
    let bad = || format!("'{text}' is not a volume to attach: use NAME:/PATH or NAME:/PATH:ro");
    let (rest, readonly) = match text.strip_suffix(":ro") {
        Some(rest) => (rest, true),
        None => (text, false),
    };
    // A name has no slash, so the first ":/" ends it.
    let at = rest.find(":/").filter(|n| *n > 0).ok_or_else(bad)?;
    let path = &rest[at + 1..];
    let is_root = path.split('/').all(|part| part.is_empty() || part == ".");
    if is_root || path.split('/').any(|part| part == "..") || path.contains(':') {
        return Err(bad());
    }
    Ok(MountSpec::volume(&rest[..at], path, readonly))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes() {
        assert_eq!(parse_size("512m"), Ok(512 << 20));
        assert_eq!(parse_size("16G"), Ok(16 << 30));
        assert_eq!(parse_size("1t"), Ok(1 << 40));
        assert_eq!(parse_size(DEFAULT_SIZE), Ok(16 << 30));
        for bad in ["", "g", "16", "1.5g", "-1g", "16gb", "99999999999t", "1€"] {
            assert!(parse_size(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn volumes_to_attach() {
        let is = |text: &str, name: &str, path: &str, readonly: bool| {
            assert_eq!(
                parse_attach(text),
                Ok(MountSpec::volume(name, path, readonly))
            );
        };
        is("home:/home/dev", "home", "/home/dev", false);
        is("home:/home/dev:ro", "home", "/home/dev", true);
        is("shop: a copy:/data", "shop: a copy", "/data", false);
        for bad in [
            "",
            "home",
            "home:",
            "home:data",
            ":/data",
            "home:/",
            "home://",
            "home:/./",
            "home:/a/..",
            "home:/a:rw",
            "home:/a:b",
        ] {
            assert!(parse_attach(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn words_for_secrets() {
        let mut found = SecretFiles::default();
        assert!(secrets_text("v", &found).starts_with("No file"));
        found.paths = vec![".env".into(), ".netrc".into()];
        let text = secrets_text("v", &found);
        assert!(text.contains("\n  .env\n  .netrc\n"), "{text}");
        found.more = true;
        assert!(secrets_text("v", &found).contains("\n  and more\n"));
    }

    #[test]
    fn words_for_a_volume() {
        let v = |managed, disk: Option<&str>| VolumeInfo {
            name: "v".into(),
            dir: None,
            disk_image: disk.map(String::from),
            fstype: None,
            quota_bytes: Some(1 << 30),
            used_bytes: 0,
            managed,
            home_of: None,
        };
        assert_eq!(kind(&v(true, Some("/d"))), "shared");
        assert_eq!(kind(&v(false, Some("/d"))), "disk image");
        assert_eq!(kind(&v(false, None)), "folder");
        assert!(usage(&v(true, Some("/d"))).contains(" of "));
        assert!(!usage(&v(false, None)).contains(" of "));
    }
}
