//! Pure dockerd launch plan: command-line flags and daemon.json, derived from
//! the shared `runtime_config::DockerConfig`. No I/O and no `libc`, so it is
//! unit-testable on any host.

use runtime_config::{DockerConfig, DockerNetwork, DockerStorageDriver};

/// Build the daemon.json document: the user's `daemon_json` object plus the
/// `data-root` / `storage-driver` fields pinned from the typed config (they
/// always win so the daemon lands on the provisioned data disk).
pub fn daemon_json(cfg: &DockerConfig) -> serde_json::Value {
    let mut base: serde_json::Map<String, serde_json::Value> = cfg
        .daemon_json
        .iter()
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    base.insert(
        "data-root".to_string(),
        serde_json::Value::String("/var/lib/docker".to_string()),
    );
    let driver = match cfg.storage_driver {
        DockerStorageDriver::Overlay2 => "overlay2",
        DockerStorageDriver::Vfs => "vfs",
        DockerStorageDriver::FuseOverlayfs => "fuse-overlayfs",
    };
    base.insert(
        "storage-driver".to_string(),
        serde_json::Value::String(driver.to_string()),
    );
    serde_json::Value::Object(base)
}

/// Build the `dockerd` argument list. Host/none: no bridge, no iptables.
/// Bridge: no networking flags at all.
pub fn dockerd_args(cfg: &DockerConfig, developer_group: bool) -> Vec<String> {
    let mut args = Vec::new();
    // Bridge mode adds no networking flags: MTU and friends come from
    // daemon.json only (dockerd refuses a flag that duplicates a daemon.json key).
    if cfg.network != DockerNetwork::Bridge {
        args.push("--bridge=none".to_string());
        args.push("--iptables=false".to_string());
        args.push("--ip6tables=false".to_string());
    }
    args.push(format!("--host=unix://{}", cfg.socket));
    if developer_group {
        args.push("--group=developer".to_string());
    }
    args.push("--pidfile=/run/docker.pid".to_string());
    args
}

/// Tag of the Docker data-disk entry (`kind == "disk"`, `target ==
/// "/var/lib/docker"`) in the `NANOSB_MOUNTS` JSON.
pub fn data_disk_tag(mounts_json: &str) -> Option<String> {
    let mounts: Vec<serde_json::Value> = serde_json::from_str(mounts_json).ok()?;
    mounts.iter().find_map(|m| {
        let field = |k: &str| m.get(k).and_then(|v| v.as_str());
        if field("kind") == Some("disk") && field("target") == Some("/var/lib/docker") {
            field("tag").map(str::to_string)
        } else {
            None
        }
    })
}

/// Pick the device whose serial equals `tag` exactly. `devices` holds
/// `(dev_path, serial)`. There is deliberately no prefix fallback: guessing a
/// disk could format the wrong one.
pub fn select_data_disk(tag: &str, devices: &[(String, String)]) -> Option<String> {
    devices
        .iter()
        .find(|(_, serial)| serial == tag)
        .map(|(dev, _)| dev.clone())
}

/// What to do with the data disk, decided from its first 1 MiB.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiskAction {
    Format,
    Mount,
    Refuse(String),
}

/// ext4 magic (`0x53 0xEF`, little-endian) sits at offset 1080. A disk is
/// formatted only when it is entirely zero; any other content is refused.
pub fn plan_disk(head: &[u8]) -> DiskAction {
    if head.get(1080..1082) == Some(&[0x53, 0xEF][..]) {
        DiskAction::Mount
    } else if head.iter().all(|b| *b == 0) {
        DiskAction::Format
    } else {
        DiskAction::Refuse("data disk has an unknown filesystem; refusing to format".to_string())
    }
}

/// True when the device exceeds the filesystem by more than 1 MiB.
pub fn needs_resize(device_bytes: u64, fs_bytes: u64) -> bool {
    device_bytes > fs_bytes.saturating_add(1 << 20)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    #[test]
    fn host_mode_disables_bridge_and_iptables() {
        let a = dockerd_args(
            &DockerConfig {
                enabled: true,
                ..Default::default()
            },
            false,
        );
        for f in [
            "--bridge=none",
            "--iptables=false",
            "--ip6tables=false",
            "--host=unix:///var/run/docker.sock",
            "--pidfile=/run/docker.pid",
        ] {
            assert!(a.contains(&f.to_string()), "{f}");
        }
        assert!(!a.iter().any(|x| x.starts_with("--group")));
    }

    #[test]
    fn bridge_args_never_duplicate_daemon_json_keys() {
        let cfg = DockerConfig {
            enabled: true,
            network: DockerNetwork::Bridge,
            daemon_json: HashMap::from([("mtu".into(), serde_json::json!(1400))]),
            ..Default::default()
        };
        let a = dockerd_args(&cfg, true);
        let keys: Vec<String> = daemon_json(&cfg)
            .as_object()
            .unwrap()
            .keys()
            .cloned()
            .collect();
        for k in keys {
            assert!(
                !a.iter().any(|x| x.starts_with(&format!("--{k}"))),
                "--{k} duplicated"
            );
        }
        assert!(!a
            .iter()
            .any(|x| x.starts_with("--bridge") || x.starts_with("--iptables")));
        assert!(a.contains(&"--group=developer".to_string()));
    }

    #[test]
    fn daemon_json_pins_data_root_and_driver() {
        let cfg = DockerConfig {
            enabled: true,
            storage_driver: DockerStorageDriver::Vfs,
            ..Default::default()
        };
        let j = daemon_json(&cfg);
        assert_eq!(j["data-root"], "/var/lib/docker");
        assert_eq!(j["storage-driver"], "vfs");
    }

    #[test]
    fn select_data_disk_ignores_other_disks() {
        let devs = vec![
            ("/dev/vda".to_string(), "disk0".to_string()),
            ("/dev/vdb".to_string(), "disk1".to_string()),
        ];
        assert_eq!(
            select_data_disk("disk1", &devs).as_deref(),
            Some("/dev/vdb")
        );
        assert_eq!(select_data_disk("disk7", &devs), None);
        assert_eq!(select_data_disk("disk", &devs), None);
    }

    #[test]
    fn plan_disk_formats_only_blank() {
        assert!(matches!(plan_disk(&vec![0u8; 1 << 20]), DiskAction::Format));
        let mut ext4 = vec![0u8; 1 << 20];
        ext4[1080] = 0x53;
        ext4[1081] = 0xEF;
        assert!(matches!(plan_disk(&ext4), DiskAction::Mount));
        let mut xfs = vec![0u8; 1 << 20];
        xfs[..4].copy_from_slice(b"XFSB");
        assert!(matches!(plan_disk(&xfs), DiskAction::Refuse(_)));
    }

    #[test]
    fn plan_resize_when_device_larger() {
        assert!(needs_resize(8 << 30, 4 << 30));
        assert!(!needs_resize(4 << 30, (4 << 30) - 4096));
    }

    #[test]
    fn data_disk_tag_from_mounts_env() {
        let j = r#"[{"kind":"virtiofs","target":"/workspace","tag":"m0"},{"kind":"disk","target":"/var/lib/docker","tag":"disk1"}]"#;
        assert_eq!(data_disk_tag(j).as_deref(), Some("disk1"));
        assert_eq!(data_disk_tag("[]"), None);
        assert_eq!(data_disk_tag("not json"), None);
    }
}
