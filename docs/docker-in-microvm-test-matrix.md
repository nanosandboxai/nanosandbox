# Docker-in-microVM — behavior → test matrix

Every Docker-in-microVM behavior (Epics 7/8, see
[decisions/docker-in-microvm.md](decisions/docker-in-microvm.md)) mapped to the
test(s) that prove it. Live evidence (date, host, firmware, image, counts) is in
[live-verification.md](live-verification.md).

**Levels**

- **unit** — runs in CI with no VM (`cargo test`; guest crate via
  `scripts/guest-test.sh` and the `exec-agent` CI job).
- **live** — `#[ignore]` test that boots a real microVM; opt-in, run per
  [live-verification.md](live-verification.md).
- **script** — shell test under `test/` (CI runs `test_install_replace.sh` and
  `test_netfilter_overlay.sh`; `test_apply_docker_live.sh` is live, `NANOSB_LIVE=1`).
- **CI** — asserted by a workflow step (`.github/workflows/*.yml`), not a test.

**GAP** marks a behavior (or part of one) with no automated test. Gaps are
listed at the end.

Path abbreviations: `rc` = `runtime/crates/runtime-config/src/lib.rs`,
`rt` = `runtime/crates/runtime/src`, `host` = `crates/host/src`,
`proto` = `crates/protocol/src`, `plan` = `guest/crates/exec-agent/src/docker_plan.rs`,
`sup` = `src/supervisor`, `client` = `crates/client/tests`,
`yml` = `sandbox/crates/sandbox/src/config/file.rs`.

## 1. Validation and front-door parity

| Behavior | Test(s) | Level |
|---|---|---|
| `runtime` other than `dockerd` rejected | `rc::validate_rejects_unimplemented_runtimes`, `yml::test_resolve_docker_unknown_runtime_fails_loud`, `host/spec.rs::spec_to_config_rejects_unsupported_docker_runtimes_and_network_none` | unit |
| `storage_driver` (`overlay2`/`vfs` ok, `fuse-overlayfs` rejected) | `rc::validate_rejects_fuse_overlayfs`, `rc::validate_accepts_vfs_and_bridge`, `rc::test_docker_config_storage_driver_fuse_overlayfs_wire`, `proto/types.rs::docker_storage_driver_fuse_overlayfs_wire`, `plan::daemon_json_maps_fuse_overlayfs` | unit |
| `network` (`none` rejected, unknown rejected) | `rc::validate_rejects_network_none`, `yml::test_resolve_docker_rejects_unknown_network`, `host/spec.rs::spec_to_config_rejects_unsupported_docker_runtimes_and_network_none` | unit |
| `data_size_bytes` (≥ 1 GiB, zero rejected) | `rc::validate_rejects_small_data_disk`, `yml::test_resolve_docker_rejects_zero_data_size`, `host/deploy.rs::prepare_spawn_docker_zero_size_errors` | unit |
| `socket` must be on `/run` / `/var/run` | `rc::validate_socket_must_be_on_run_tmpfs` | unit |
| `rootless: true` rejected | `rc::test_docker_validate_rejects_rootless_when_enabled`, `yml::test_resolve_docker_rejects_rootless_when_enabled` | unit |
| `daemon_json` allowlist (forbidden / unknown keys, credential-bearing entries) | `rc::test_docker_validate_rejects_forbidden_daemon_key`, `rc::test_docker_validate_rejects_unknown_daemon_key`, `rc::test_docker_validate_rejects_mirror_userinfo`, `rc::test_docker_validate_rejects_credential_preload`, `rc::test_docker_validate_rejects_empty_preload`, `rc::test_docker_validate_allows_clean_config`, `rc::test_docker_validate_disabled_never_fails`, `rc::validate_ignores_everything_when_disabled`, `yml::test_resolve_docker_rejects_forbidden_daemon_key`, `yml::test_resolve_docker_rejects_unknown_daemon_key`, `yml::test_resolve_docker_rejects_credential_preload`, `yml::test_resolve_docker_allows_safe_daemon_json`, `src/helper.rs::spec_with_forbidden_daemon_json_is_rejected` | unit |
| Parity — `SandboxSpec` (cloud / shim front doors) | `host/spec.rs::spec_to_config_rejects_invalid_docker`, `host/spec.rs::spec_to_config_maps_docker_enums`, `host/spec.rs::spec_to_config_without_docker_has_no_docker_block`, `src/helper.rs::spec_with_invalid_docker_is_rejected`, `src/helper.rs::docker_absent_maps_to_none`, `proto/types.rs::sandbox_spec_docker_roundtrips`, `proto/types.rs::sandbox_spec_docker_partial_json_gets_epic_defaults`, `proto/types.rs::sandbox_spec_docker_legacy_json_still_parses`, `proto/types.rs::docker_config_schema_properties_match_struct` | unit |
| Parity — `sandbox.yml` (local front door) | `yml::test_parse_docker_block`, `yml::test_docker_block_rejects_unknown_fields`, `yml::test_resolve_docker_absent_means_none`, `yml::test_resolve_docker_per_sandbox_replaces_defaults`, `yml::test_resolve_docker_bridge_round_trips`, `yml::test_resolve_docker_bridge_disabled_is_ok` | unit |
| Parity — `nanosb apply` (dry run = real apply, idempotent) | `src/deploy.rs::dry_run_and_real_apply_agree_for_docker_sandbox`, `src/deploy.rs::apply_on_unchanged_docker_sandbox_has_no_side_effects`, `src/deploy.rs::deploy_plan_with_docker_wires_data_disk_and_exec_agent`; `test/test_apply_docker_live.sh` ("apply --dry-run prints unchanged", "second nanosb apply prints unchanged") | unit, script (live) |
| Parity — one block through all three front doors in one test | none; each front door calls the shared `DockerConfig::validate()` and is tested separately (rows above) | **GAP (partial)** |

## 2. Data disk

| Behavior | Test(s) | Level |
|---|---|---|
| Disk selected by exact virtio-blk tag only | `plan::data_disk_tag_from_mounts_env`, `plan::select_data_disk_ignores_other_disks` | unit |
| Empty tag never selects a disk | `plan::empty_tags_never_select_a_disk` | unit |
| Format only a blank disk; mount ext4 | `plan::plan_disk_formats_only_blank`; live `client/epic7_docker_live.rs::docker_reaches_ready_status` (blank disk formatted by the guest) | unit, live |
| Refuse an unknown filesystem (e.g. XFS) | `plan::plan_disk_formats_only_blank` (`XFSB` head → `Refuse`) | unit |
| Refuse a short head; scan the whole head | `plan::plan_disk_refuses_short_heads_and_scans_the_whole_head`, `plan::ext4_fs_bytes_rejects_bad_heads` | unit |
| Grow host image + `resize2fs` in guest | `plan::plan_resize_when_device_larger`, `plan::ext4_fs_bytes_uses_block_size`, `plan::ext4_fs_bytes_combines_64bit_high_word`, `plan::ext4_fs_bytes_rejects_a_block_size_that_overflows`, `host/deploy.rs::prepare_spawn_with_docker_grows_existing_image`, `host/deploy.rs::prepare_spawn_with_docker_is_idempotent`, `host/deploy.rs::prepare_spawn_with_docker_creates_data_disk_and_mount`, `sup/mod.rs::restart_regrows_a_tail_discarded_docker_data_disk`; live `client/epic7_docker_live.rs::grown_disk_is_resized`, `test/test_apply_docker_live.sh` ("nanosb restart after stop brings Docker back with its data") | unit, live |
| Fail closed: no data disk / refused disk → `dockerd` never starts on the rootfs, status `failed` | decision logic covered by the `plan_disk` / `select_data_disk` rows; the fail-closed branch itself (`guest/crates/exec-agent/src/docker.rs` `bootstrap`) has no test | **GAP** |
| Docker disabled adds no disk | `host/deploy.rs::prepare_spawn_docker_disabled_adds_no_disk`, `host/deploy.rs::prepare_spawn_without_docker_adds_no_disk`, `host/deploy.rs::plan_docker_has_no_side_effects` | unit |

## 3. Readiness, restart budget, status

| Behavior | Test(s) | Level |
|---|---|---|
| Ready only on `GET /_ping` → `200 OK` | `plan::ping_ok_accepts_only_200_ok`; live `client/epic7_docker_live.rs::docker_reaches_ready_status`, `client/epic7_docker_live.rs::epic7_docker_live` | unit, live |
| Stale socket is not "running" | live `client/epic7_docker_live.rs::stale_socket_is_not_running` | live |
| Missing `dockerd` → `failed` | `plan::find_in_path_uses_path_order_and_default`; live `client/epic7_docker_live.rs::status_failed_when_dockerd_missing` | unit, live |
| Restart budget: 1/2/4 s backoff, give up after 3 consecutive failures, success resets | `plan::backoff_is_1_2_4_then_give_up`, `plan::three_consecutive_failed_attempts_give_up`, `plan::a_successful_restart_resets_the_failure_streak`, `plan::alternating_success_and_crash_never_gives_up` | unit |
| Status-file states (`starting` / `ready` / `restarting` / `failed` / `stopped`) | `sup/proto.rs::docker_status_none_when_docker_disabled`, `sup/proto.rs::docker_status_starting_when_exec_unavailable`, `plan::status_is_stopped_only_for_a_stopped_body`, `sup/mod.rs::drain_script_without_pidfile_writes_stopped_and_exits_zero`; live `client/epic7_docker_live.rs::docker_reaches_ready_status`, `client/epic7_docker_live.rs::status_failed_when_dockerd_missing` | unit, live |

## 4. Wire and CLI surface

| Behavior | Test(s) | Level |
|---|---|---|
| `Status.docker` wire compat (absent field = byte-identical legacy wire) | `proto/verbs.rs::status_without_docker_is_wire_identical`, `proto/verbs.rs::status_with_docker_round_trips`, `proto/types.rs::docker_status_round_trips`, `rc::test_sandbox_config_docker_absent_is_byte_identical`, `rc::docker_config_without_auths_serializes_unchanged` | unit |
| `docker` / `docker_bridge` capabilities | `proto/hello.rs::capability_docker_as_str`, `proto/hello.rs::capability_docker_bridge_as_str`, `proto/hello.rs::capability_docker_bridge_serde_round_trips`, `sup/proto.rs::capabilities_include_docker_and_never_unknown`, `src/bin/nanosb_runtime.rs::helper_capabilities_advertise_docker_and_never_unknown` | unit |
| `nanosb describe` output (`docker: <state>[ (<error>)]`) | `src/deploy.rs::formats_every_state_without_error`, `src/deploy.rs::formats_every_state_with_error`; `test/test_apply_docker_live.sh` ("describe: docker: ready") | unit, script (live) |

## 5. Lifecycle: drain, stop, restart

| Behavior | Test(s) | Level |
|---|---|---|
| Drain order: write `stopped` → `TERM` dockerd → `sync` → `umount /var/lib/docker` | `sup/mod.rs::drain_script_is_posix_and_ordered`, `sup/mod.rs::production_drain_script_is_byte_identical_to_legacy`, `sup/mod.rs::drain_script_terminates_a_live_pid`, `sup/mod.rs::drain_only_on_graceful_stop_with_docker` | unit |
| Drain on a paused sandbox (resume, then drain) | live `client/docker_lifecycle_live.rs::paused_stop_drains_live` | live |
| Stop / restart bounds | `sup/mod.rs::graceful_stop_wait_covers_drain_and_stop`, `sup/mod.rs::deadline_for_zero_timeout_is_none`, `sup/mod.rs::deadline_for_nonzero_timeout_is_some`, `src/deploy.rs::restart_respawns_only_when_the_request_was_not_delivered`; live `client/docker_lifecycle_live.rs::in_place_restart_keeps_images_live`, `test/test_apply_docker_live.sh` ("nanosb stop finishes within 10s", "nanosb restart after stop brings Docker back with its data") | unit, live |
| ext4 clean unmount (no journal recovery on next boot) | live `client/docker_lifecycle_live.rs::paused_stop_drains_live`, `client/epic7_docker_live.rs::stale_socket_is_not_running` (images persist across graceful stop) | live |

## 6. Bridge networking (Tier 2)

| Behavior | Test(s) | Level |
|---|---|---|
| Capability gated on the netfilter marker | `sup/proto.rs::docker_capabilities_gate_bridge_on_netfilter`, `rt/firmware.rs::docker_netfilter_supported_in_requires_marker_beside_firmware`, `rt/firmware.rs::marker_with_firmware_is_supported`, `rt/firmware.rs::no_firmware_is_unsupported`, `rt/firmware.rs::marker_next_to_first_firmware_wins` | unit |
| Create-time error for `network: bridge` without marker / NIC / gvproxy (`rt/runtime/libkrun.rs`) | none (predicate tested above; the error branch is not) | **GAP** |
| Guest pre-check (bridge netfilter present only matters in bridge mode) | `plan::bridge_precheck_requires_bridge_netfilter_only_in_bridge_mode`, `plan::host_mode_disables_bridge_and_iptables` | unit |
| Bridge, NAT, published port end to end | live `client/epic8_bridge_live.rs::epic8_bridge_live` | live |
| MTU from `daemon_json` only (no duplicate CLI flag) | `plan::bridge_args_never_duplicate_daemon_json_keys`, `plan::daemon_json_pins_data_root_and_driver`; live `client/epic8_bridge_live.rs::bridge_mtu_from_daemon_json` | unit, live |
| `NFT_COMPAT` (and the rest of the overlay) required | `test/test_netfilter_overlay.sh` ("check fails … naming CONFIG_NFT_COMPAT", pristine configs fail, idempotent, overlaid set passes); CI `--built` check in `deps-build.yml` / `release.yml` | script, CI |
| Builds without bridge need `--network host` | live `client/docker_lifecycle_live.rs::docker_build_needs_host_network_live` | live |

## 7. Registry auth

| Behavior | Test(s) | Level |
|---|---|---|
| Delivery channel (auths leave `NANOSB_DOCKER`, ride the boot-env file) | `rt/runtime/libkrun.rs::docker_guest_env_routes_registry_auths_out_of_nanosb_docker`, `rt/runtime/libkrun.rs::docker_auth_dropped_without_boot_env_file`, `rc::move_registry_auths_into_env_keeps_user_docker_config`, `plan::registry_auths_from_env_parses_and_rejects_garbage`; live `client/registry_auth_live.rs::authenticated_pull_from_private_registry` | unit, live |
| Docker Hub key (`https://index.docker.io/v1/`) | `plan::auth_json_keys_docker_hub_as_the_cli_expects`, `plan::auth_json_lists_every_host`, `plan::auth_json_is_base64_user_pass`, `plan::base64_matches_rfc4648_vectors` | unit |
| Redaction (never in `config.json`, `Debug`, cmdline) | `rc::registry_auth_debug_redacts_password`, `host/deploy.rs::docker_registry_password_never_in_config_json`, `host/deploy.rs::registry_creds_ignored_when_docker_disabled`, `host/spec.rs::spec_to_config_skips_registry_credentials_when_docker_disabled`; live `client/registry_auth_live.rs::authenticated_pull_from_private_registry` (leak report) | unit, live |
| Boot-env file unlinked after boot | `rt/runtime/libkrun.rs::boot_env_file_path_comes_from_the_agent_mount`, `rt/runtime/libkrun.rs::remove_boot_env_file_tolerates_a_missing_file`, `src/deploy.rs::extract_boot_env_removes_env_from_config`; live `client/boot_env_live.rs::boot_env_file_is_removed_and_docker_auth_scrubbed` | unit, live |
| Workload env scrubbed of Docker auth | `rt/runtime/libkrun.rs::workload_scrub_env_lists_only_docker_auth`; live `client/boot_env_live.rs::boot_env_file_is_removed_and_docker_auth_scrubbed`, `client/registry_auth_live.rs::authenticated_pull_from_private_registry` | unit, live |

## 8. Workload user

| Behavior | Test(s) | Level |
|---|---|---|
| Exec agent stays resident as root (Docker sandbox) | `host/deploy.rs::docker_without_command_runs_the_agent_resident_as_root`, `host/deploy.rs::prepare_spawn_keeps_workload_and_runs_agent_resident`, `host/deploy.rs::wire_docker_for_local_config_adds_disk_and_resident_exec_agent` | unit |
| Idle workload for interactive Docker sandboxes | `src/tui/tests.rs::interactive_docker_runs_agent_resident_with_idle_workload`, `src/tui/tests.rs::interactive_without_docker_keeps_agent_as_pid1` | unit |
| PTY session runs as the workload user | `src/tui/tests.rs::pty_session_requests_workload_user`, `guest/crates/exec-agent/src/workload_user.rs::{parses_numbers_and_numeric_strings,a_request_can_ask_for_either_identity}`; live `src/tui/vm_test.rs::docker_interactive_session_runs_as_developer` | unit, live |
| Created user gets a locked shadow entry | `rt/runtime/libkrun.rs::created_user_gets_a_locked_shadow_entry_when_the_image_has_shadow` | unit |
| Docker group / config dir for the user | `plan::docker_config_dir_is_group_writable_only_with_developer`; live `client/epic7_docker_live.rs::epic7_docker_live` (`docker info` / `run` as `developer`) | unit, live |

## 9. Host resources, crash and confinement

| Behavior | Test(s) | Level |
|---|---|---|
| Disk quota counts allocated bytes (sparse image) | `sup/mod.rs::dir_size_counts_allocated_bytes_of_sparse_files` | unit |
| Offline start from the cached image | live `client/docker_lifecycle_live.rs::offline_cached_image_live` | live |
| VMM crash → `stopped` with the exit code | `sup/mod.rs::final_exit_code_keeps_crashes_and_requested_stops_apart`, `sup/mod.rs::reconcile_marks_dead_running_pid_as_stopped`; live `client/docker_lifecycle_live.rs::vmm_crash_reports_exit_code_live` | unit, live |
| libkrun built with `panic=abort` | live `vmm_crash_reports_exit_code_live` simulates the abort with `SIGABRT`; nothing asserts that the built `libkrun.a` uses `panic=abort` (`runtime/scripts/build-libkrun.sh`) | **GAP (partial)** |
| User share confined to its directory and usable | live `client/docker_lifecycle_live.rs::user_share_is_confined_and_usable_live` | live |
| Seatbelt allows the firmware's symlink target dir | `rt/firmware.rs::firmware_read_dirs_include_a_symlink_target_dir`, `rt/firmware.rs::firmware_read_dirs_for_a_missing_file_is_just_the_dir`, `rt/firmware.rs::firmware_dir_is_the_first_dir_holding_it`, `rt/firmware.rs::macos_firmware_dir_in_finds_the_first_holder` | unit |

## 10. Install and packaging

| Behavior | Test(s) | Level |
|---|---|---|
| Installers replace files via a new inode (`rm` + `cp`) | `test/test_install_replace.sh` (`package-install.sh` and `install-deps/install.sh`, 4 cases; plus 2 `ensure-runtime.sh` and 2 `scripts/install.sh` marker cases) | script (CI) |
| Netfilter marker — build (`write-netfilter-marker.sh` after `--built` check) | CI steps in `deps-build.yml` / `release.yml` / `runtime/scripts/build-all.sh`; no test drives `write-netfilter-marker.sh` itself | CI, **GAP (partial)** |
| Netfilter marker — install (copied when present, a stale one removed when absent) — `package-install.sh`, `install-deps/install.sh`, `sdk/ensure-runtime.sh`, `scripts/install.sh` (runtime bundle step, even when install-deps fails soft) | `test/test_install_replace.sh` ("installs marker", "re-run without marker … removes stale marker", "ensure-runtime.sh: bundle without marker removes a stale marker", "install.sh: reinstall with a bundle without marker removes a stale marker") | script (CI) |
| Netfilter marker — package (`package-sdk.sh`, `sdk/build-runtime-bundle.sh`) | none | **GAP** |
| Runtime reads the marker | `rt/firmware.rs::marker_with_firmware_is_supported`, `rt/firmware.rs::docker_netfilter_supported_in_requires_marker_beside_firmware` | unit |

## Gaps

1. **Cross-front-door parity** — no single test feeds one `docker` block through
   `sandbox.yml`, `SandboxSpec` and `apply` and compares the results.
2. **Data-disk fail-closed branch** — `docker.rs` (`bootstrap`) refusing to
   start `dockerd` without the data disk is untested (only the decision helpers
   in `docker_plan.rs` are).
3. **Bridge create-time error** — the `SandboxCreationFailed` errors in
   `libkrun.rs` for `network: bridge` without the marker / NIC / gvproxy.
4. **`panic=abort` build flag** — only simulated live with `SIGABRT`.
5. **Marker build script** — `write-netfilter-marker.sh` runs only in CI/build
   steps; no test asserts its output.
6. **Marker packaging** — `package-sdk.sh` / `build-runtime-bundle.sh` carrying
   `libkrunfw.docker-netfilter` into the bundle is untested.

Linux/KVM: every live row above has run only on macOS arm64; see
[live-verification.md](live-verification.md) for the pending Linux/KVM run.
