//! FFI-free conversion of a protocol `SandboxSpec` into a runtime sandbox config.

use std::collections::HashMap;

use nanosb_protocol::{MountSpec, SandboxSpec};
use runtime_config::{
    Mount, NetworkConfig, NetworkMode, NetworkScope, PortMapping, RuntimeMode, SandboxConfig,
};

/// Typed error for mount conversion. `Unsupported` maps to the protocol
/// `unsupported` code at the verb boundary.
#[derive(Debug)]
pub enum MountError {
    Unsupported(String),
    Volume(crate::shared_volumes::Error),
}

impl std::fmt::Display for MountError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            MountError::Unsupported(msg) => write!(f, "unsupported mount: {msg}"),
            MountError::Volume(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for MountError {}

/// The mount of the shared volume `name`: its disk. A sandbox that only reads
/// gets a disk of its own later ([`crate::deploy::prepare_supervisor_spawn`]).
fn shared_volume_mount(name: &str, spec: &MountSpec) -> Result<Mount, MountError> {
    let plain = MountSpec {
        options: spec.options.clone(),
        ..MountSpec::volume(name, &spec.guest_path, spec.readonly)
    };
    if *spec != plain {
        return Err(MountError::Unsupported(format!(
            "the mount of the shared volume '{name}' takes only a guest path, readonly and options"
        )));
    }
    let root = nanosb_platform::sys::nanosb_home().join("volumes");
    let volume =
        crate::shared_volumes::SharedVolume::open(&root, name).map_err(MountError::Volume)?;
    Ok(shared_disk_mount(
        name,
        volume.disk(),
        &spec.guest_path,
        spec.readonly,
        &spec.options,
    ))
}

/// The mount of the disk of the shared volume `name`.
pub(crate) fn shared_disk_mount(
    name: &str,
    disk: std::path::PathBuf,
    guest_path: &str,
    readonly: bool,
    options: &[String],
) -> Mount {
    let mut mount = Mount::bind(disk, guest_path);
    mount.disk_image = Some("raw".into());
    mount.fstype = Some("ext4".into());
    mount.readonly = readonly;
    // What is deleted in the guest leaves the file on the host, too. A volume
    // can come from another sandbox, device or user, so a program on it gets
    // no other rights than those of whoever starts it, and it opens no devices.
    mount.options = options
        .iter()
        .cloned()
        .chain(["discard", "nodev", "nosuid"].map(Into::into))
        .collect();
    mount.volume = Some(name.into());
    mount
}

/// Convert a protocol `MountSpec` into a runtime `Mount`.
pub fn mount_spec_to_mount(spec: &MountSpec) -> Result<Mount, MountError> {
    if let Some(name) = &spec.volume {
        return shared_volume_mount(name, spec);
    }
    let tmpfs = spec.tmpfs || spec.mount_type == nanosb_protocol::MountType::Tmpfs;
    if spec.required && (spec.disk_image.is_none() || spec.file || tmpfs) {
        return Err(MountError::Unsupported(format!(
            "the mount at '{}' is required, and only a disk_image can be",
            spec.guest_path
        )));
    }
    if spec.host_path.is_empty() && (spec.disk_image.is_some() || !tmpfs) {
        return Err(MountError::Unsupported(format!(
            "the mount at '{}' names neither a host_path nor a volume",
            spec.guest_path
        )));
    }
    let mut mount = if let Some(format) = &spec.disk_image {
        let mut m = Mount::virtiofs(std::path::PathBuf::from(&spec.host_path), &spec.guest_path);
        m.disk_image = Some(format.clone());
        m.fstype = spec.fstype.clone();
        m
    } else if tmpfs {
        Mount::tmpfs(&spec.guest_path)
    } else {
        match spec.mount_type {
            nanosb_protocol::MountType::Virtiofs => {
                Mount::virtiofs(std::path::PathBuf::from(&spec.host_path), &spec.guest_path)
            }
            nanosb_protocol::MountType::Bind => {
                Mount::bind(std::path::PathBuf::from(&spec.host_path), &spec.guest_path)
            }
            nanosb_protocol::MountType::Tmpfs => Mount::tmpfs(&spec.guest_path),
        }
    };
    mount.readonly = spec.readonly;
    mount.file = spec.file;
    mount.options = spec.options.clone();
    mount.uid = spec.uid;
    mount.gid = spec.gid;
    mount.required = spec.required;
    if mount.mount_type != runtime_config::MountType::Tmpfs
        && mount.disk_image.is_none()
        && !mount.file
        && !mount.host_path.exists()
    {
        return Err(MountError::Unsupported(format!(
            "mount host path '{}' does not exist",
            mount.host_path.display()
        )));
    }
    if (mount.file || mount.disk_image.is_some())
        && mount.fstype.is_none()
        && mount.disk_image.is_some()
    {
        return Err(MountError::Unsupported(
            "disk-image mount requires a fstype".to_string(),
        ));
    }
    Ok(mount)
}

/// Build an FFI-free runtime sandbox config from a protocol spec (without spawning).
pub fn spec_to_config(spec: &SandboxSpec) -> anyhow::Result<SandboxConfig> {
    let image = runtime_config::normalize_image(&spec.image);
    let mut config = SandboxConfig::builder()
        .name(spec.name.clone().unwrap_or_default())
        .image(&image)
        .cpus(spec.cpus.unwrap_or(2))
        .memory_mb(spec.memory_mb.unwrap_or(4096))
        .timeout_secs(spec.timeout_secs.unwrap_or(3600))
        .runtime_mode(RuntimeMode::Next)
        .build();

    if let Some(w) = &spec.workdir {
        config.workdir = w.clone();
    }
    if let Some(u) = &spec.user {
        config.user = Some(u.clone());
    }
    if let Some(h) = &spec.home {
        config.home = Some(h.clone());
    }
    config.pull_policy = match spec.pull_policy {
        nanosb_protocol::PullPolicy::Always => runtime_config::PullPolicy::Always,
        nanosb_protocol::PullPolicy::Missing => runtime_config::PullPolicy::Missing,
        nanosb_protocol::PullPolicy::Never => runtime_config::PullPolicy::Never,
    };
    config.env = spec.env.clone();
    config.labels = spec.labels.clone();
    config.ephemeral = spec.ephemeral;

    for m in &spec.mounts {
        let mount = mount_spec_to_mount(m)?;
        config.mounts.push(mount);
    }
    crate::home_volume::part_homes(&mut config);

    config.network = NetworkConfig {
        enabled: spec.network.enabled,
        mode: match spec.network.mode.as_deref() {
            Some("none") => NetworkMode::None,
            Some("bridge") => NetworkMode::Bridge,
            Some("tsi") | None => NetworkMode::Tsi,
            Some(other) => anyhow::bail!("unknown network mode '{other}'"),
        },
        scope: match spec.network.scope.as_deref() {
            Some("none") => NetworkScope::None,
            Some("group") => NetworkScope::Group,
            Some("public") => NetworkScope::Public,
            Some("private") => NetworkScope::Private,
            Some("any") | None => NetworkScope::Any,
            Some(other) => anyhow::bail!("unknown network scope '{other}'"),
        },
        port_mappings: spec
            .network
            .publish
            .iter()
            .map(|p| PortMapping {
                host_port: p.host_port,
                container_port: p.container_port,
                protocol: p.protocol.clone(),
                bind_address: p.bind_address.clone(),
            })
            .collect(),
        dns: spec.network.dns.clone(),
        dns_zones: spec.network.dns_zones.clone(),
        policy: spec.network.policy.clone(),
    };

    if let Some(cmd) = &spec.command {
        config.command = Some(cmd.clone());
        config.command_args = spec.command_args.clone();
    }

    if let Some(h) = &spec.hostname {
        config.hostname = Some(h.clone());
    }
    config.scripts = spec.scripts.clone();
    config.stat_virtualization = spec.stat_virtualization.map(|s| {
        use nanosb_protocol::StatVirtualization as S;
        match s {
            S::Strict => "strict",
            S::Relaxed => "relaxed",
            S::Off => "off",
        }
        .to_string()
    });
    config.security_profile = match spec.security_profile {
        nanosb_protocol::SecurityProfile::Default => "default",
        nanosb_protocol::SecurityProfile::Restricted => "restricted",
    }
    .to_string();
    config.rlimits = spec.rlimits.iter().map(format_rlimit).collect();
    config.registry = spec
        .registry
        .iter()
        .map(|r| runtime_config::RegistryConfig {
            host: r.host.clone(),
            insecure: r.insecure,
            skip_tls_verify: r.skip_tls_verify,
        })
        .collect();
    if let Some(docker) = &spec.docker {
        let docker_config = runtime_config::DockerConfig {
            enabled: docker.enabled,
            runtime: match docker.runtime {
                nanosb_protocol::DockerRuntime::Dockerd => runtime_config::DockerRuntime::Dockerd,
                nanosb_protocol::DockerRuntime::Podman => runtime_config::DockerRuntime::Podman,
                nanosb_protocol::DockerRuntime::Containerd => {
                    runtime_config::DockerRuntime::Containerd
                }
            },
            storage_driver: match docker.storage_driver {
                nanosb_protocol::DockerStorageDriver::Overlay2 => {
                    runtime_config::DockerStorageDriver::Overlay2
                }
                nanosb_protocol::DockerStorageDriver::Vfs => {
                    runtime_config::DockerStorageDriver::Vfs
                }
                nanosb_protocol::DockerStorageDriver::FuseOverlayfs => {
                    runtime_config::DockerStorageDriver::FuseOverlayfs
                }
            },
            data_size_bytes: docker.data_size_bytes,
            network: match docker.network {
                nanosb_protocol::DockerNetwork::Host => runtime_config::DockerNetwork::Host,
                nanosb_protocol::DockerNetwork::None => runtime_config::DockerNetwork::None,
                nanosb_protocol::DockerNetwork::Bridge => runtime_config::DockerNetwork::Bridge,
            },
            daemon_json: docker.daemon_json.clone(),
            preload_images: docker.preload_images.clone(),
            rootless: docker.rootless,
            socket: docker.socket.clone(),
            // Secret: `extract_boot_env` moves these into the boot env before
            // `config.json` is written.
            registry_auths: if docker.enabled {
                spec.registry
                    .iter()
                    .filter_map(|r| match (&r.username, &r.password) {
                        (Some(username), Some(password)) => {
                            Some(runtime_config::DockerRegistryAuth {
                                host: r.host.clone(),
                                username: username.clone(),
                                password: password.clone(),
                            })
                        }
                        _ => None,
                    })
                    .collect()
            } else {
                Vec::new()
            },
        };
        docker_config
            .validate()
            .map_err(|msg| anyhow::anyhow!("{msg}"))?;
        config.docker = Some(docker_config);
    }
    if let Some(rootfs) = &spec.rootfs {
        use nanosb_protocol::RootfsKind as K;
        config.rootfs = Some(runtime_config::RootfsConfig {
            source: match rootfs.kind {
                K::Oci => runtime_config::RootfsSource::Oci,
                K::LocalDir => runtime_config::RootfsSource::LocalDir,
                K::DiskImage => runtime_config::RootfsSource::DiskImage,
            },
            path: rootfs.path.clone(),
            fstype: rootfs.fstype.clone(),
            format: rootfs.format.clone(),
            read_only: rootfs.read_only,
            overlay: false,
        });
    }
    if let Some(rootfs) = &config.rootfs {
        rootfs.check_users_image().map_err(anyhow::Error::msg)?;
    }
    config.patches = spec.patches.iter().map(rootfs_patch_to_config).collect();

    let create_secrets: HashMap<String, String> = spec
        .secrets
        .iter()
        .filter_map(|s| s.value.clone().map(|v| (s.key.clone(), v)))
        .collect();
    for (env_key, secret_name) in &spec.secret_env {
        let value = create_secrets
            .get(secret_name)
            .cloned()
            .or_else(|| std::env::var(secret_name).ok())
            .ok_or_else(|| {
                anyhow::anyhow!(
                    "secret '{secret_name}' referenced by secret_env '{env_key}' is not defined"
                )
            })?;
        config.env.insert(env_key.clone(), value);
    }

    check_boot_texts(&config)?;
    Ok(config)
}

/// The most that `patches`, and `scripts`, can have: each reaches the guest's agent as one
/// variable, and Linux starts no program with one of 128 KiB.
const BOOT_TEXT_MAX: usize = 127 * 1024;

fn check_boot_texts(config: &SandboxConfig) -> anyhow::Result<()> {
    // The host itself applies them to a folder.
    let folder = match config.rootfs.as_ref().map(|r| &r.source) {
        Some(runtime_config::RootfsSource::LocalDir) => true,
        Some(runtime_config::RootfsSource::DiskImage) => false,
        _ => runtime_config::image_root_is_folder(),
    };
    if folder {
        return Ok(());
    }
    // As the guest gets them: a source is on its boot disk, whatever it is called here.
    let mut patches = config.patches.clone();
    for (n, patch) in patches.iter_mut().enumerate() {
        use runtime_config::RootfsPatchConfig::{CopyDir, CopyFile};
        if let CopyFile { from, .. } | CopyDir { from, .. } = patch {
            *from = format!("{}/{n}", runtime_config::PATCH_STAGE_DIR);
        }
    }
    for (field, len) in [
        ("patches", serde_json::to_string(&patches)?.len()),
        ("scripts", serde_json::to_string(&config.scripts)?.len()),
    ] {
        anyhow::ensure!(
            len <= BOOT_TEXT_MAX,
            "the texts of `{field}` take {} KiB, and all of them together can have {} KiB: \
             put long ones into files, and copy them with a `copy_file` patch",
            len.div_ceil(1024),
            BOOT_TEXT_MAX / 1024
        );
    }
    Ok(())
}

fn format_rlimit(r: &nanosb_protocol::Rlimit) -> String {
    let soft = r
        .soft
        .map(|v| v.to_string())
        .unwrap_or_else(|| "-".to_string());
    let hard = r
        .hard
        .map(|v| v.to_string())
        .unwrap_or_else(|| "-".to_string());
    format!("{}={}:{}", r.resource.to_uppercase(), soft, hard)
}

fn rootfs_patch_to_config(p: &nanosb_protocol::RootfsPatch) -> runtime_config::RootfsPatchConfig {
    use nanosb_protocol::RootfsPatch as P;
    use runtime_config::RootfsPatchConfig as C;
    match p {
        P::Mkdir { path, mode } => C::Mkdir {
            path: path.clone(),
            mode: *mode,
        },
        P::Text {
            path,
            content,
            mode,
        } => C::Text {
            path: path.clone(),
            content: content.clone(),
            mode: *mode,
        },
        P::CopyFile { from, to, mode } => C::CopyFile {
            from: from.clone(),
            to: to.clone(),
            mode: *mode,
        },
        P::CopyDir { from, to } => C::CopyDir {
            from: from.clone(),
            to: to.clone(),
        },
        P::Remove { path, recursive } => C::Remove {
            path: path.clone(),
            recursive: *recursive,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(json: &str) -> SandboxSpec {
        serde_json::from_str(json).expect("valid spec json")
    }

    /// They reach the guest as one variable each, and Linux takes none of 128 KiB.
    #[test]
    fn patches_and_scripts_that_are_too_long_are_refused() {
        let said = |spec: &SandboxSpec| spec_to_config(spec).map(drop).map_err(|e| e.to_string());
        let text = |kib: usize| nanosb_protocol::RootfsPatch::Text {
            path: "/f".into(),
            content: "x".repeat(kib << 10),
            mode: None,
        };
        let mut spec = SandboxSpec::new("alpine");
        spec.patches = vec![text(60), text(60)];
        assert_eq!(said(&spec), Ok(()));
        spec.patches.push(text(60));
        let why = said(&spec).unwrap_err();
        assert!(
            why.contains("`patches`") && why.contains("181 KiB"),
            "{why}"
        );
        // A folder root gets them from the host.
        spec.rootfs = Some(nanosb_protocol::RootfsSpec {
            kind: nanosb_protocol::RootfsKind::LocalDir,
            path: Some("/r".into()),
            fstype: None,
            format: None,
            read_only: false,
        });
        assert_eq!(said(&spec), Ok(()));
        let mut spec = SandboxSpec::new("alpine");
        spec.scripts.insert("s".into(), "x".repeat(200 << 10));
        assert!(said(&spec).unwrap_err().contains("`scripts`"));
        // An image's root that is a folder gets them from the host too.
        std::env::set_var("NANOSB_OCI_ROOTFS", "dir");
        let folder = said(&spec);
        std::env::remove_var("NANOSB_OCI_ROOTFS");
        assert_eq!(folder.is_ok(), !cfg!(windows), "{folder:?}");
        // The guest is not told where a source is on the host.
        let mut spec = SandboxSpec::new("alpine");
        spec.patches = (0..600)
            .map(|n| nanosb_protocol::RootfsPatch::CopyFile {
                from: format!("/{}/{n}", "x".repeat(200)),
                to: format!("/opt/{n}"),
                mode: None,
            })
            .collect();
        assert_eq!(said(&spec), Ok(()));
    }

    #[test]
    fn a_mount_needs_a_host_path_or_a_volume_unless_it_is_a_tmpfs() {
        let mount = |json: &str| {
            let m: MountSpec = serde_json::from_str(json).unwrap();
            mount_spec_to_mount(&m).map_err(|e| e.to_string())
        };
        for json in [
            r#"{"guest_path":"/d"}"#,
            r#"{"guest_path":"/d","file":true}"#,
            r#"{"guest_path":"/d","disk_image":"raw","fstype":"ext4"}"#,
            r#"{"guest_path":"/d","disk_image":"raw","fstype":"ext4","tmpfs":true}"#,
        ] {
            let e = mount(json).unwrap_err();
            assert!(
                e.contains("neither a host_path nor a volume"),
                "{json}: {e}"
            );
        }
        assert!(mount(r#"{"guest_path":"/d","tmpfs":true}"#).is_ok());
        assert!(mount(r#"{"guest_path":"/d","mount_type":"tmpfs"}"#).is_ok());
    }

    #[test]
    fn only_a_disk_by_its_path_can_be_required() {
        let mount = |more: &str| {
            let json = format!(r#"{{"guest_path":"/d","required":true{more}}}"#);
            let m: MountSpec = serde_json::from_str(&json).unwrap();
            mount_spec_to_mount(&m).map_err(|e| e.to_string())
        };
        let m = mount(r#","host_path":"/v/disk.raw","disk_image":"raw","fstype":"ext4""#).unwrap();
        assert!(m.required && m.must_work() && m.volume.is_none());
        for more in [
            r#","host_path":"/""#,
            r#","tmpfs":true"#,
            r#","host_path":"/v/disk.raw","disk_image":"raw","fstype":"ext4","file":true"#,
        ] {
            let e = mount(more).unwrap_err();
            assert!(e.contains("only a disk_image can be"), "{more}: {e}");
        }
        assert!(mount(r#","volume":"home""#).is_err());
        // Who does not use it sends and stores nothing new.
        let plain = MountSpec::bind("/h", "/d");
        assert!(!serde_json::to_string(&plain).unwrap().contains("required"));
        let plain = mount_spec_to_mount(&MountSpec::bind("/", "/d")).unwrap();
        assert!(!serde_json::to_string(&plain).unwrap().contains("required"));
    }

    #[test]
    fn spec_to_config_keeps_the_pull_policy_for_every_start() {
        for (policy, stored) in [
            ("always", None),
            ("missing", Some("missing")),
            ("never", Some("never")),
        ] {
            let mut spec = SandboxSpec::new("alpine");
            spec.pull_policy = serde_json::from_value(policy.into()).unwrap();
            let config = serde_json::to_value(spec_to_config(&spec).unwrap()).unwrap();
            // (The default is not written: as before, and as an older version reads it.)
            assert_eq!(config.get("pull_policy").and_then(|p| p.as_str()), stored);
        }
    }

    #[test]
    fn spec_to_config_maps_every_network_scope() {
        for (name, want) in [
            ("none", NetworkScope::None),
            ("group", NetworkScope::Group),
            ("public", NetworkScope::Public),
            ("private", NetworkScope::Private),
            ("any", NetworkScope::Any),
        ] {
            let cfg = spec_to_config(&spec(&format!(
                r#"{{"name":"t","image":"alpine","network":{{"enabled":true,"scope":"{name}"}}}}"#
            )))
            .unwrap();
            assert_eq!(cfg.network.scope, want, "{name}");
        }
        let err = spec_to_config(&spec(
            r#"{"name":"t","image":"alpine","network":{"enabled":true,"scope":"lan"}}"#,
        ))
        .unwrap_err();
        assert!(err.to_string().contains("unknown network scope"), "{err}");
    }

    #[test]
    fn spec_to_config_without_docker_has_no_docker_block() {
        let cfg = spec_to_config(&spec(r#"{"name":"t","image":"alpine"}"#)).unwrap();
        assert!(cfg.docker.is_none());
    }

    #[test]
    fn spec_to_config_rejects_invalid_docker() {
        let err = spec_to_config(&spec(
            r#"{"name":"t","image":"alpine","docker":{"enabled":true,"runtime":"podman"}}"#,
        ))
        .unwrap_err();
        assert!(err.to_string().contains("docker"), "{err}");
    }

    #[test]
    fn spec_to_config_copies_only_complete_registry_credentials() {
        let cfg = spec_to_config(&spec(
            r#"{"name":"t","image":"alpine","docker":{"enabled":true},
                "registry":[
                  {"host":"a.io","username":"u","password":"p"},
                  {"host":"b.io","username":"u"},
                  {"host":"c.io","password":"p"},
                  {"host":"d.io"}]}"#,
        ))
        .unwrap();
        let auths = cfg.docker.unwrap().registry_auths;
        assert_eq!(auths.len(), 1);
        assert_eq!(auths[0].host, "a.io");
        assert_eq!(auths[0].username, "u");
        assert_eq!(auths[0].password, "p");
    }

    #[test]
    fn spec_to_config_skips_registry_credentials_when_docker_disabled() {
        let cfg = spec_to_config(&spec(
            r#"{"name":"t","image":"alpine","docker":{"enabled":false},
                "registry":[{"host":"a.io","username":"u","password":"p"}]}"#,
        ))
        .unwrap();
        assert!(cfg.docker.unwrap().registry_auths.is_empty());
    }

    #[test]
    fn spec_to_config_maps_docker_enums() {
        let cfg = spec_to_config(&spec(
            r#"{"name":"t","image":"alpine","docker":{"enabled":true,
                "runtime":"dockerd","storage_driver":"vfs","network":"bridge"}}"#,
        ))
        .unwrap();
        let d = cfg.docker.unwrap();
        assert_eq!(d.runtime, runtime_config::DockerRuntime::Dockerd);
        assert_eq!(d.storage_driver, runtime_config::DockerStorageDriver::Vfs);
        assert_eq!(d.network, runtime_config::DockerNetwork::Bridge);
    }

    #[test]
    fn spec_to_config_rejects_unsupported_docker_runtimes_and_network_none() {
        for docker in [
            r#"{"enabled":true,"runtime":"containerd"}"#,
            r#"{"enabled":true,"network":"none"}"#,
        ] {
            let json = format!(r#"{{"name":"t","image":"alpine","docker":{docker}}}"#);
            assert!(spec_to_config(&spec(&json)).is_err(), "{docker}");
        }
    }
}
