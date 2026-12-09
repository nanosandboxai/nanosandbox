//! Pure dockerd launch plan: command-line flags and daemon.json, derived from
//! the shared `runtime_config::DockerConfig`. No I/O and no `libc`, so it is
//! unit-testable on any host.

use runtime_config::{DockerConfig, DockerStorageDriver};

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
/// Bridge: no networking flags (MTU and friends come from daemon.json only).
pub fn dockerd_args(cfg: &DockerConfig, developer_group: bool) -> Vec<String> {
    let mut args = Vec::new();
    match cfg.network {
        runtime_config::DockerNetwork::Bridge => {
            if let Some(mtu) = cfg.daemon_json.get("mtu").and_then(|v| v.as_u64()) {
                args.push(format!("--mtu={}", mtu));
            }
        }
        runtime_config::DockerNetwork::Host | runtime_config::DockerNetwork::None => {
            args.push("--bridge=none".to_string());
            args.push("--iptables=false".to_string());
            args.push("--ip6tables=false".to_string());
        }
    }
    args.push(format!("--host=unix://{}", cfg.socket));
    if developer_group {
        args.push("--group=developer".to_string());
    }
    args.push("--pidfile=/run/docker.pid".to_string());
    args
}

#[cfg(test)]
mod tests {
    use super::*;
    use runtime_config::DockerNetwork;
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
}
