//! Pure dockerd launch plan: command-line flags and daemon.json, derived from
//! the shared `runtime_config::DockerConfig`. No I/O and no `libc`, so it is
//! unit-testable on any host.

use std::time::Duration;

use runtime_config::{DockerConfig, DockerNetwork, DockerRegistryAuth, DockerStorageDriver};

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
            // An empty tag could match a disk that has no serial at all.
            field("tag").filter(|t| !t.is_empty()).map(str::to_string)
        } else {
            None
        }
    })
}

/// Pick the device whose serial equals `tag` exactly. `devices` holds
/// `(dev_path, serial)`. There is deliberately no prefix fallback: guessing a
/// disk could format the wrong one.
pub fn select_data_disk(tag: &str, devices: &[(String, String)]) -> Option<String> {
    if tag.is_empty() {
        return None;
    }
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
/// formatted only when it is entirely zero; any other content is refused. A
/// head too short to hold a superblock proves nothing, so it is refused too.
pub fn plan_disk(head: &[u8]) -> DiskAction {
    if head.len() < 1082 {
        DiskAction::Refuse("data disk is too small or unreadable; refusing to format".to_string())
    } else if head.get(1080..1082) == Some(&[0x53, 0xEF][..]) {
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

/// Filesystem size in bytes from the ext4 superblock (at offset 1024 of
/// `head`): block count times block size. `None` when the head is too short,
/// the magic is missing, or the arithmetic overflows. `statvfs` is not used
/// because it excludes metadata overhead and so under-reports the size.
pub fn ext4_fs_bytes(head: &[u8]) -> Option<u64> {
    let sb = head.get(1024..1024 + 0x154)?;
    if sb[0x38..0x3A] != [0x53, 0xEF] {
        return None;
    }
    let le32 = |off: usize| u32::from_le_bytes([sb[off], sb[off + 1], sb[off + 2], sb[off + 3]]);
    let mut blocks = u64::from(le32(4));
    if le32(0x60) & 0x80 != 0 {
        blocks |= u64::from(le32(0x150)) << 32;
    }
    let block_size = 1024u64.checked_shl(le32(24))?;
    if block_size.checked_shr(le32(24)) != Some(1024) {
        return None;
    }
    blocks.checked_mul(block_size)
}

/// True iff `response` is an HTTP reply to `GET /_ping` with status `200` and
/// body `OK`, which is what a ready dockerd answers.
pub fn ping_ok(response: &[u8]) -> bool {
    let Some(split) = response.windows(4).position(|w| w == b"\r\n\r\n") else {
        return false;
    };
    let (head, body) = (&response[..split], &response[split + 4..]);
    let status_line = head.split(|&b| b == b'\n').next().unwrap_or_default();
    let status_line = String::from_utf8_lossy(status_line);
    status_line.split_whitespace().nth(1) == Some("200") && body.trim_ascii() == b"OK"
}

/// Delay before restart attempt `restarts + 1` (1 s, 2 s, 4 s), or `None` once
/// three restarts have already been attempted.
pub fn next_backoff(restarts: u32) -> Option<Duration> {
    match restarts {
        0..=2 => Some(Duration::from_secs(1 << restarts)),
        _ => None,
    }
}

/// Restart accounting for the dockerd supervisor. `restarts` is the
/// cumulative count reported in the status file; `failed_attempts` counts
/// consecutive restart attempts that never reached `ready` and alone drives the
/// backoff and the give-up decision.
#[derive(Debug, Default)]
pub struct RestartBudget {
    restarts: u32,
    failed_attempts: u32,
}

impl RestartBudget {
    /// Begin a restart attempt: the delay to wait first, or `None` to give up.
    pub fn begin_attempt(&mut self) -> Option<Duration> {
        let delay = next_backoff(self.failed_attempts)?;
        self.restarts += 1;
        Some(delay)
    }

    /// The attempt reached `ready`: the failure streak ends.
    pub fn attempt_succeeded(&mut self) {
        self.failed_attempts = 0;
    }

    /// The attempt did not reach `ready`.
    pub fn attempt_failed(&mut self) {
        self.failed_attempts += 1;
    }

    /// Restarts attempted so far.
    pub fn restarts(&self) -> u32 {
        self.restarts
    }
}

/// Pre-flight for bridge mode: docker0/NAT need the kernel's bridge netfilter
/// (`/proc/sys/net/bridge/bridge-nf-call-iptables`). Returns the failure
/// reason when `network` is bridge and the kernel lacks it.
pub fn bridge_precheck(network: DockerNetwork, bridge_nf_present: bool) -> Option<&'static str> {
    (network == DockerNetwork::Bridge && !bridge_nf_present)
        .then_some("guest kernel lacks bridge netfilter")
}

/// Standard-alphabet (RFC 4648) base64 with `=` padding.
pub fn base64_encode(input: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(ALPHABET[((n >> (18 - 6 * i)) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// The key the Docker CLI looks up for Docker Hub credentials.
pub const DOCKER_HUB_AUTH_KEY: &str = "https://index.docker.io/v1/";

/// `config.json` `auths` key for a registry host. Docker Hub (`docker.io`,
/// `index.docker.io`, `registry-1.docker.io`, with or without a scheme or
/// path) maps to [`DOCKER_HUB_AUTH_KEY`], the only key the Docker CLI checks
/// for Hub; every other host is used verbatim.
pub fn docker_auth_key(host: &str) -> String {
    let bare = host
        .trim()
        .trim_start_matches("https://")
        .trim_start_matches("http://");
    let name = bare.split('/').next().unwrap_or(bare).to_ascii_lowercase();
    match name.as_str() {
        "docker.io" | "index.docker.io" | "registry-1.docker.io" => DOCKER_HUB_AUTH_KEY.to_string(),
        _ => host.to_string(),
    }
}

/// Docker client `config.json` body: `{"auths": {"<key>": {"auth": base64("user:pass")}}}`,
/// keyed by [`docker_auth_key`].
pub fn docker_auth_json(auths: &[DockerRegistryAuth]) -> serde_json::Value {
    let mut map = serde_json::Map::new();
    for a in auths {
        let token = base64_encode(format!("{}:{}", a.username, a.password).as_bytes());
        map.insert(
            docker_auth_key(&a.host),
            serde_json::json!({ "auth": token }),
        );
    }
    serde_json::json!({ "auths": map })
}

/// Whether a Docker status-file body records `stopped`: the drain's
/// clean-shutdown marker, which ends dockerd supervision (no restart, no
/// `ready` report). A missing or unparsable body is not `stopped`.
pub fn status_is_stopped(body: Option<&[u8]>) -> bool {
    body.and_then(|b| serde_json::from_slice::<nanosb_protocol::types::DockerStatus>(b).ok())
        .is_some_and(|s| s.state == nanosb_protocol::types::DockerState::Stopped)
}

/// Mode of `DOCKER_CONFIG_DIR`: setgid 2770 when it is group-owned by
/// `developer` (so `docker login` and buildx can write there), else root 0750.
pub fn docker_config_dir_mode(developer_group: bool) -> u32 {
    if developer_group {
        0o2770
    } else {
        0o750
    }
}

/// Parse the `NANOSB_DOCKER_AUTH` env value. The error never echoes the input
/// (it holds passwords).
pub fn registry_auths_from_env(raw: &str) -> Result<Vec<DockerRegistryAuth>, String> {
    serde_json::from_str(raw).map_err(|e| {
        format!(
            "invalid registry auth list (line {}, column {})",
            e.line(),
            e.column()
        )
    })
}

/// Filesystem type of the topmost mount at `target` in a `/proc/mounts` body.
pub fn mount_fstype<'a>(mounts: &'a str, target: &str) -> Option<&'a str> {
    mounts.lines().rev().find_map(|l| {
        let mut f = l.split_whitespace();
        let _src = f.next()?;
        let tgt = f.next()?;
        let fstype = f.next()?;
        (tgt == target).then_some(fstype)
    })
}

/// Failure reason when the image has no `dockerd`.
pub const DOCKERD_MISSING: &str = "dockerd not found in image; use a *-docker agent image";

/// `PATH` used when the guest environment has none (the usual default).
pub const DEFAULT_PATH: &str = "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin";

/// The first `PATH` entry (from `path_var`, or [`DEFAULT_PATH`] when unset)
/// where `is_file(dir/name)` holds — the binary `Command::new(name)` spawns.
pub fn find_in_path(
    path_var: Option<&str>,
    name: &str,
    is_file: impl Fn(&std::path::Path) -> bool,
) -> Option<std::path::PathBuf> {
    path_var
        .unwrap_or(DEFAULT_PATH)
        .split(':')
        .filter(|d| !d.is_empty())
        .map(|d| std::path::Path::new(d).join(name))
        .find(|p| is_file(p))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    #[test]
    fn empty_tags_never_select_a_disk() {
        let devs = vec![("/dev/vda".to_string(), String::new())];
        assert_eq!(select_data_disk("", &devs), None);
        let j = r#"[{"kind":"disk","target":"/var/lib/docker","tag":""}]"#;
        assert_eq!(data_disk_tag(j), None);
    }

    #[test]
    fn plan_disk_refuses_short_heads_and_scans_the_whole_head() {
        assert!(matches!(plan_disk(&[]), DiskAction::Refuse(_)));
        assert!(matches!(plan_disk(&[0u8; 1000]), DiskAction::Refuse(_)));
        let mut late = vec![0u8; 1 << 20];
        late[(1 << 20) - 1] = 1;
        assert!(matches!(plan_disk(&late), DiskAction::Refuse(_)));
    }

    #[test]
    fn find_in_path_uses_path_order_and_default() {
        let present = |p: &std::path::Path| {
            p == std::path::Path::new("/usr/bin/dockerd")
                || p == std::path::Path::new("/opt/x/dockerd")
        };
        assert_eq!(
            find_in_path(Some("/opt/x:/usr/bin"), "dockerd", present),
            Some(std::path::PathBuf::from("/opt/x/dockerd"))
        );
        // Unset PATH falls back to the default search path.
        assert_eq!(
            find_in_path(None, "dockerd", present),
            Some(std::path::PathBuf::from("/usr/bin/dockerd"))
        );
        assert_eq!(find_in_path(Some("::/nope"), "dockerd", present), None);
        assert_eq!(find_in_path(None, "mkfs.ext4", present), None);
    }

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

    fn sb_head(blocks_lo: u32, log: u32, incompat: u32, blocks_hi: u32) -> Vec<u8> {
        let mut h = vec![0u8; 1 << 20];
        let put = |h: &mut Vec<u8>, off: usize, v: u32| {
            h[1024 + off..1024 + off + 4].copy_from_slice(&v.to_le_bytes())
        };
        put(&mut h, 4, blocks_lo);
        put(&mut h, 24, log);
        put(&mut h, 0x60, incompat);
        put(&mut h, 0x150, blocks_hi);
        h[1080] = 0x53;
        h[1081] = 0xEF;
        h
    }

    #[test]
    fn ext4_fs_bytes_uses_block_size() {
        assert_eq!(ext4_fs_bytes(&sb_head(1_048_576, 2, 0, 0)), Some(4 << 30));
    }

    #[test]
    fn ext4_fs_bytes_combines_64bit_high_word() {
        let h = sb_head(0, 2, 0x80, 1);
        assert_eq!(ext4_fs_bytes(&h), Some((1u64 << 32) * 4096));
        // hi word is ignored without the 64BIT feature
        assert_eq!(ext4_fs_bytes(&sb_head(10, 2, 0, 1)), Some(10 * 4096));
    }

    #[test]
    fn ext4_fs_bytes_rejects_bad_heads() {
        assert_eq!(ext4_fs_bytes(&vec![0u8; 1 << 20]), None);
        assert_eq!(ext4_fs_bytes(&sb_head(1, 2, 0, 0)[..1100]), None);
    }

    #[test]
    fn ext4_fs_bytes_rejects_a_block_size_that_overflows() {
        // log 54 shifts every bit of 1024 out (wrapping to 0): detected by the
        // round-trip check, not by `checked_shl`.
        assert_eq!(ext4_fs_bytes(&sb_head(1, 54, 0, 0)), None);
        // log >= 64 is rejected by `checked_shl` itself.
        assert_eq!(ext4_fs_bytes(&sb_head(1, 64, 0, 0)), None);
        // A product that overflows u64 is rejected too.
        assert_eq!(ext4_fs_bytes(&sb_head(u32::MAX, 50, 0x80, u32::MAX)), None);
    }

    #[test]
    fn daemon_json_maps_fuse_overlayfs() {
        let cfg = DockerConfig {
            enabled: true,
            storage_driver: DockerStorageDriver::FuseOverlayfs,
            ..Default::default()
        };
        assert_eq!(daemon_json(&cfg)["storage-driver"], "fuse-overlayfs");
        let cfg = DockerConfig {
            enabled: true,
            storage_driver: DockerStorageDriver::Overlay2,
            ..Default::default()
        };
        assert_eq!(daemon_json(&cfg)["storage-driver"], "overlay2");
    }

    #[test]
    fn ping_ok_accepts_only_200_ok() {
        assert!(ping_ok(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nOK"));
        assert!(!ping_ok(b"HTTP/1.1 500 Internal Server Error\r\n\r\n"));
        assert!(!ping_ok(b""));
    }

    #[test]
    fn backoff_is_1_2_4_then_give_up() {
        use std::time::Duration;
        assert_eq!(next_backoff(0), Some(Duration::from_secs(1)));
        assert_eq!(next_backoff(1), Some(Duration::from_secs(2)));
        assert_eq!(next_backoff(2), Some(Duration::from_secs(4)));
        assert_eq!(next_backoff(3), None);
    }

    #[test]
    fn alternating_success_and_crash_never_gives_up() {
        let mut b = RestartBudget::default();
        for _ in 0..10 {
            assert_eq!(b.begin_attempt(), Some(Duration::from_secs(1)));
            b.attempt_succeeded();
        }
        assert_eq!(b.restarts(), 10);
    }

    #[test]
    fn three_consecutive_failed_attempts_give_up() {
        let mut b = RestartBudget::default();
        for secs in [1, 2, 4] {
            assert_eq!(b.begin_attempt(), Some(Duration::from_secs(secs)));
            b.attempt_failed();
        }
        assert_eq!(b.begin_attempt(), None);
        assert_eq!(b.restarts(), 3);
    }

    #[test]
    fn a_successful_restart_resets_the_failure_streak() {
        let mut b = RestartBudget::default();
        b.begin_attempt();
        b.attempt_failed();
        b.begin_attempt();
        b.attempt_failed();
        b.begin_attempt();
        b.attempt_succeeded();
        assert_eq!(b.begin_attempt(), Some(Duration::from_secs(1)));
    }

    #[test]
    fn bridge_precheck_requires_bridge_netfilter_only_in_bridge_mode() {
        assert_eq!(
            bridge_precheck(DockerNetwork::Bridge, false),
            Some("guest kernel lacks bridge netfilter")
        );
        assert_eq!(bridge_precheck(DockerNetwork::Bridge, true), None);
        assert_eq!(bridge_precheck(DockerNetwork::Host, false), None);
    }

    fn auth(host: &str, user: &str, pass: &str) -> DockerRegistryAuth {
        DockerRegistryAuth {
            host: host.to_string(),
            username: user.to_string(),
            password: pass.to_string(),
        }
    }

    #[test]
    fn docker_config_dir_is_group_writable_only_with_developer() {
        assert_eq!(docker_config_dir_mode(true), 0o2770);
        assert_eq!(docker_config_dir_mode(false), 0o750);
    }

    #[test]
    fn auth_json_is_base64_user_pass() {
        let v = docker_auth_json(&[auth("ghcr.io", "u", "p")]);
        assert_eq!(
            v,
            serde_json::json!({"auths": {"ghcr.io": {"auth": "dTpw"}}})
        );
    }

    #[test]
    fn auth_json_keys_docker_hub_as_the_cli_expects() {
        for host in [
            "docker.io",
            "index.docker.io",
            "registry-1.docker.io",
            "Docker.IO",
            "https://index.docker.io/v1/",
        ] {
            let v = docker_auth_json(&[auth(host, "u", "p")]);
            assert_eq!(
                v["auths"]["https://index.docker.io/v1/"]["auth"], "dTpw",
                "{host}"
            );
            assert_eq!(v["auths"].as_object().unwrap().len(), 1, "{host}");
        }
        assert_eq!(docker_auth_key("ghcr.io"), "ghcr.io");
        assert_eq!(
            docker_auth_key("my.docker.io.example"),
            "my.docker.io.example"
        );
    }

    #[test]
    fn status_is_stopped_only_for_a_stopped_body() {
        assert!(status_is_stopped(Some(
            br#"{"state":"stopped","restarts":0,"updated_ms":0}"#
        )));
        assert!(!status_is_stopped(Some(
            br#"{"state":"restarting","restarts":1,"updated_ms":5}"#
        )));
        assert!(!status_is_stopped(Some(b"garbage")));
        assert!(!status_is_stopped(None));
    }

    #[test]
    fn auth_json_lists_every_host() {
        let v = docker_auth_json(&[auth("a.io", "u", "p"), auth("b.io", "x", "y")]);
        assert_eq!(v["auths"]["a.io"]["auth"], "dTpw");
        assert_eq!(v["auths"]["b.io"]["auth"], "eDp5");
    }

    #[test]
    fn base64_matches_rfc4648_vectors() {
        for (input, want) in [
            ("", ""),
            ("f", "Zg=="),
            ("fo", "Zm8="),
            ("foo", "Zm9v"),
            ("foob", "Zm9vYg=="),
            ("fooba", "Zm9vYmE="),
            ("foobar", "Zm9vYmFy"),
        ] {
            assert_eq!(base64_encode(input.as_bytes()), want, "{input}");
        }
        assert_eq!(base64_encode(&[0xfb, 0xff, 0xfe]), "+//+");
    }

    #[test]
    fn registry_auths_from_env_parses_and_rejects_garbage() {
        let raw = serde_json::to_string(&[auth("ghcr.io", "u", "p")]).unwrap();
        assert_eq!(
            registry_auths_from_env(&raw).unwrap(),
            vec![auth("ghcr.io", "u", "p")]
        );
        let err = registry_auths_from_env("not json").unwrap_err();
        assert!(!err.contains("not json"));
    }

    #[test]
    fn mount_fstype_reads_proc_mounts() {
        let mounts = "rootfs / virtiofs rw 0 0\ntmpfs /run tmpfs rw,nosuid 0 0\n";
        assert_eq!(mount_fstype(mounts, "/run"), Some("tmpfs"));
        assert_eq!(mount_fstype(mounts, "/"), Some("virtiofs"));
        assert_eq!(mount_fstype(mounts, "/tmp"), None);
        let shadowed = "tmpfs /run tmpfs rw 0 0\nvirtiofs /run virtiofs rw 0 0\n";
        assert_eq!(mount_fstype(shadowed, "/run"), Some("virtiofs"));
    }
}
