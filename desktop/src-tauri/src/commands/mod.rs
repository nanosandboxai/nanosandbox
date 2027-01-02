//! Thin `#[tauri::command]` layer: validate → call the core → return a DTO.

pub mod addon;
pub mod agents;
pub mod app;
pub mod artifacts;
pub mod branch;
pub mod env;
pub mod fs;
pub mod gc;
pub mod images;
pub mod import;
pub mod inspect;
pub mod keys;
pub mod logs;
pub mod mcp;
pub mod mcp_auth;
pub mod palette;
pub mod prefs;
pub mod project;
pub mod projects_cmd;
pub mod pty;
pub mod runtime;
pub mod sandboxes;
pub mod secret_store;
pub mod settings;
pub mod skills;
pub mod snapshots;
pub mod start;
pub mod update;
pub mod volumes;
pub mod workflow;
pub mod workspace;

#[cfg(test)]
mod tests {
    use nanosb_client::testserver::FakeHelper;
    use nanosb_client::SandboxClient;

    use crate::error::{ApiError, ApiErrorCode};

    /// Records nothing: a follow never starts without its capability.
    struct NoSink;

    impl super::logs::LogSink for NoSink {
        fn send(&mut self, _: super::logs::LogEvent) -> Result<(), String> {
            Ok(())
        }
    }

    #[test]
    fn unsupported_capability_returns_unsupported() {
        let h = FakeHelper::start();
        let c = SandboxClient::connect(h.path()).unwrap();
        // The helper advertises only base lifecycle.
        let caps = vec!["lifecycle".to_string()];
        let root = tempfile::tempdir().unwrap();
        let calls: Vec<(&str, Result<(), ApiError>)> = vec![
            (
                "logs_follow",
                super::logs::start_follow(&c, &caps, "box", None, NoSink).map(|f| f.stop()),
            ),
            (
                "logs_recent",
                super::logs::recent(&c, &caps, "box", 4).map(drop),
            ),
            ("fs_list", super::fs::list(&c, &caps, "box", "/").map(drop)),
            (
                "fs_read",
                super::fs::read(&c, &caps, "box", "/etc/hosts", 1024).map(drop),
            ),
            (
                "snapshot_list",
                super::snapshots::list(&c, &caps, "box").map(drop),
            ),
            (
                "snapshot_create",
                super::snapshots::create(&c, &caps, "box").map(drop),
            ),
            (
                "snapshot_restore",
                super::snapshots::restore(&c, &caps, "s1", "box"),
            ),
            (
                "snapshot_fork",
                super::snapshots::fork(&c, &caps, "s1", "box-fork"),
            ),
            ("snapshot_remove", super::snapshots::remove(&c, &caps, "s1")),
            (
                "volume_list",
                super::volumes::list(&c, &caps, root.path()).map(drop),
            ),
            (
                "volume_create",
                super::volumes::create(&c, &caps, "v", None, None).map(drop),
            ),
            ("volume_remove", super::volumes::remove(&c, &caps, "v")),
            (
                "volume_browse",
                super::volumes::host_path(&c, &caps, "v").map(drop),
            ),
            (
                "volume_create_shared",
                super::volumes::create_shared(&c, &caps, "v", 1),
            ),
            (
                "volume_save",
                super::volumes::save(&c, &caps, "v").map(drop),
            ),
            (
                "volume_versions",
                super::volumes::versions(&c, &caps, "v").map(drop),
            ),
            (
                "volume_restore",
                super::volumes::restore(&c, &caps, "v", "c1"),
            ),
            ("volume_copy", super::volumes::copy(&c, &caps, "v", "w")),
        ];
        for (name, res) in calls {
            let err = res.expect_err(name);
            assert_eq!(err.code, ApiErrorCode::Unsupported, "{name}: {err:?}");
        }
        assert!(
            h.requests().is_empty(),
            "no verb reached the runtime: {:?}",
            h.requests()
        );
    }
}
