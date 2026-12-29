//! Sandbox management
//!
//! High-level API for creating and managing sandboxed execution environments.

use crate::boot_progress::{BootEvent, BootPhase, BootProgressFn, PullTally};
use crate::config::{ConsoleSpec, ExtraMount, RootfsSource, RuntimeMode, SandboxConfig};
use crate::error::{Error, Result};
use crate::image::{ImageManager, PulledImage};
#[cfg(not(windows))]
use crate::oci;
use crate::oci::OciBundle;
use crate::runtime::Runtime;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use tokio::time::timeout;
use tracing::{debug, error, info, warn};

/// Progress callback for sandbox creation phases.
///
/// Called with a human-readable status message at each step
/// (e.g. "Pulling image...", "Preparing rootfs...", "Configuring network...").
pub type ProgressFn = dyn Fn(&str) + Send + Sync;

/// Sandbox lifecycle status
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum SandboxStatus {
    /// Sandbox is being created
    #[default]
    Creating,
    /// Sandbox is ready but not started
    Ready,
    /// Sandbox is running
    Running,
    /// Sandbox is stopped
    Stopped,
    /// Sandbox encountered an error
    Error,
}

/// A managed sandbox instance
///
/// The runtime Sandbox is a pure VM engine: it creates, boots, stops, and
/// destroys microVMs. Gateway communication, SSH, exec, and secrets are
/// handled by the `gateway` crate in the sandbox layer.
#[allow(dead_code)]
pub struct Sandbox {
    /// Unique identifier
    id: String,
    /// Configuration
    config: SandboxConfig,
    /// Current status
    status: SandboxStatus,
    /// Runtime instance
    runtime: Option<Runtime>,
    /// OCI bundle
    bundle: Option<OciBundle>,
    /// Image manager
    image_manager: Arc<ImageManager>,
    /// Pulled image info
    pulled_image: Option<PulledImage>,
    /// Creation timestamp
    created_at: DateTime<Utc>,
    /// Structured boot progress (see [`Sandbox::create_with_boot_progress`]).
    boot_progress: Option<BootProgressFn>,
}

/// Boot `config` from the shared read-only ext4 base image of `pulled`
/// (built on first use). Returns the sandbox's bundle directory, which holds
/// no rootfs here but the VM driver's per-sandbox files: the boot files, the
/// writable disk when there is no supervisor dir (WIN-30) and the VM run
/// dir. Removed with the sandbox, like a directory-root bundle.
fn use_disk_image_rootfs(
    config: &mut SandboxConfig,
    image_manager: &ImageManager,
    pulled: &PulledImage,
    id: &str,
) -> Result<OciBundle> {
    let base = image_manager.ext4_base_image(pulled)?;
    let bundle = OciBundle::create(
        &image_manager
            .cache_dir()
            .join(nanosb_platform::sys::home_dirs::BUNDLES),
        id,
    )?;
    // The VM opens it later, and a restart in place again.
    bundle.has_root_disk(&base)?;
    config.rootfs = Some(crate::config::RootfsConfig {
        source: RootfsSource::DiskImage,
        path: Some(base.to_string_lossy().into_owned()),
        fstype: Some("ext4".to_string()),
        format: Some("raw".to_string()),
        read_only: true,
        overlay: true,
    });
    Ok(bundle)
}

/// The bundle directory of a sandbox with a disk image of the user's as its root, for what
/// its boot needs. A folder root needs none.
fn users_image_bundle(
    config: &SandboxConfig,
    cache_dir: &std::path::Path,
    id: &str,
) -> Result<Option<OciBundle>> {
    if !config.rootfs.as_ref().is_some_and(|r| r.is_users_image()) {
        return Ok(None);
    }
    let bundles = cache_dir.join(nanosb_platform::sys::home_dirs::BUNDLES);
    OciBundle::create(&bundles, id).map(Some)
}

/// Whether an OCI image boots in disk mode: from the image's shared ext4
/// base with the sandbox's own fixed-size writable disk over it, so the
/// disk quota is a hard limit and snapshots copy one file (WIN-31). Always
/// on Windows; on macOS and Linux for the next runtime mode, unless
/// `NANOSB_OCI_ROOTFS=dir` asks for the extracted directory root.
pub fn disk_mode(config: &SandboxConfig) -> bool {
    cfg!(windows)
        || config.runtime_mode == RuntimeMode::Next && !crate::config::image_root_is_folder()
}

impl Sandbox {
    /// Create a new sandbox from configuration
    ///
    /// This will:
    /// 1. Detect available runtime (libkrun FFI on all platforms)
    /// 2. Pull image, extract layers, create OCI bundle
    /// 3. Create the VM via libkrun
    pub async fn create(config: SandboxConfig) -> Result<Self> {
        Self::create_with_progress(config, None).await
    }

    /// Create a new sandbox with a progress callback for status updates.
    ///
    /// The callback is invoked at each phase of sandbox creation with a
    /// human-readable message (e.g. "Pulling image...", "Preparing rootfs...").
    pub async fn create_with_progress(
        config: SandboxConfig,
        on_progress: Option<&ProgressFn>,
    ) -> Result<Self> {
        Self::create_inner(config, on_progress, None).await
    }

    /// [`Self::create`], reporting each [`BootPhase`] to `on_boot`: `image`
    /// (`cached`, or the pull's bytes), `rootfs` here, then `network` and
    /// `vm` from [`Self::start_next`]. A non-OCI rootfs skips `image` and
    /// `rootfs`.
    pub async fn create_with_boot_progress(
        config: SandboxConfig,
        on_boot: BootProgressFn,
    ) -> Result<Self> {
        Self::create_inner(config, None, Some(on_boot)).await
    }

    async fn create_inner(
        mut config: SandboxConfig,
        on_progress: Option<&ProgressFn>,
        on_boot: Option<BootProgressFn>,
    ) -> Result<Self> {
        let progress = |msg: &str| {
            if let Some(cb) = on_progress {
                cb(msg);
            }
        };
        let boot = |ev: BootEvent| {
            if let Some(cb) = &on_boot {
                cb(ev);
            }
        };

        let id = uuid::Uuid::new_v4().to_string();
        info!("Creating sandbox {} with image {}", id, config.image);

        // Initialize runtime
        let runtime = Runtime::new().await?;

        // Non-OCI rootfs (local dir / disk image) boots directly from the
        // configured path — no image pull.
        let non_oci_rootfs = config
            .rootfs
            .as_ref()
            .is_some_and(|r| r.source != RootfsSource::Oci);

        let (bundle, pulled_image, image_manager) = if non_oci_rootfs {
            let bundle = users_image_bundle(&config, &crate::image::default_cache_dir(), &id)?;
            (bundle, None, None)
        } else {
            // Initialize image manager with per-registry config
            let cache_dir = crate::image::default_cache_dir();
            let image_manager = Arc::new(ImageManager::with_options(
                cache_dir,
                None,
                config.registry.clone(),
            )?);

            // (Its layers are read until the root is made: no removal in between.)
            let _cache_lock = image_manager.hold_cache().await?;
            // Pull image and create OCI bundle (all platforms use libkrun)
            progress("Pulling image...");
            boot(BootEvent::phase(BootPhase::Image));
            debug!("Pulling image: {}", config.image);
            let pulled = match &on_boot {
                None => {
                    let policy = config.pull_policy;
                    image_manager.pull_for_start(&config.image, policy).await?
                }
                Some(cb) => {
                    let tally = Arc::new(std::sync::Mutex::new(PullTally::new(&config.image)));
                    let (cb2, t2) = (Arc::clone(cb), Arc::clone(&tally));
                    let on_layer: crate::image::PullProgressFn = Arc::new(move |p| {
                        let ev = t2.lock().unwrap_or_else(|e| e.into_inner()).record(&p);
                        if let Some(ev) = ev {
                            cb2(ev);
                        }
                    });
                    let pulled = image_manager
                        .pull_for_start_with_progress(
                            &config.image,
                            config.pull_policy,
                            Some(on_layer),
                        )
                        .await?;
                    cb(tally.lock().unwrap_or_else(|e| e.into_inner()).finished());
                    pulled
                }
            };
            // Adopt the image's own ENV (notably PATH: agent CLIs install under
            // dirs like /root/.opencode/bin). Sandbox config wins on conflict.
            for (key, value) in &pulled.env {
                config
                    .env
                    .entry(key.clone())
                    .or_insert_with(|| value.clone());
            }

            // Disk mode: the image's shared ext4 base image is the root (WIN-29).
            if disk_mode(&config) {
                progress("Preparing disk image...");
                boot(BootEvent::phase(BootPhase::Rootfs));
                let bundle = use_disk_image_rootfs(&mut config, &image_manager, &pulled, &id)?;
                (Some(bundle), Some(pulled), Some(image_manager))
            } else {
                #[cfg(windows)]
                unreachable!("Windows always boots in disk mode");
                #[cfg(not(windows))]
                {
                    // Create OCI bundle directory (empty rootfs)
                    let bundles_dir = image_manager
                        .cache_dir()
                        .join(nanosb_platform::sys::home_dirs::BUNDLES);
                    let bundle = OciBundle::create(&bundles_dir, &id)?;

                    // Extract all layers into the bundle's rootfs. The manifest
                    // config_digest enables the golden-rootfs cache: subsequent
                    // sandboxes for the same image clone the cached tree via
                    // APFS clonefile (macOS) or recursive copy (Linux).
                    progress("Preparing rootfs...");
                    boot(BootEvent::phase(BootPhase::Rootfs));
                    debug!("Creating rootfs from {} layers", pulled.layers.len());
                    image_manager.create_rootfs(
                        &pulled.layers,
                        &bundle.rootfs_path,
                        Some(&pulled.config_digest),
                    )?;

                    progress("Generating config...");
                    let oci_config = oci::generate_config(&config, &bundle.rootfs_path);
                    bundle.write_config(&oci_config)?;

                    (Some(bundle), Some(pulled), Some(image_manager))
                }
            }
        };

        info!("Sandbox {} created successfully", id);

        Ok(Self {
            id,
            config,
            status: SandboxStatus::Ready,
            runtime: Some(runtime),
            bundle,
            image_manager: image_manager.unwrap_or_else(|| {
                Arc::new(ImageManager::with_default_cache().expect("default image manager"))
            }),
            pulled_image,
            created_at: Utc::now(),
            boot_progress: on_boot,
        })
    }

    /// Create a sandbox with a pre-existing image manager
    pub async fn create_with_manager(
        config: SandboxConfig,
        image_manager: Arc<ImageManager>,
    ) -> Result<Self> {
        Self::create_with_manager_progress(config, image_manager, None).await
    }

    /// Create a sandbox with a pre-existing image manager and progress callback.
    pub async fn create_with_manager_progress(
        mut config: SandboxConfig,
        image_manager: Arc<ImageManager>,
        on_progress: Option<&ProgressFn>,
    ) -> Result<Self> {
        let progress = |msg: &str| {
            if let Some(cb) = on_progress {
                cb(msg);
            }
        };

        {
            let id = uuid::Uuid::new_v4().to_string();
            info!("Creating sandbox {} with image {}", id, config.image);

            // Non-OCI rootfs (local dir / disk image) boots directly from the
            // configured path — no image pull.
            let non_oci_rootfs = config
                .rootfs
                .as_ref()
                .is_some_and(|r| r.source != RootfsSource::Oci);

            let (bundle, pulled_image) = if non_oci_rootfs {
                let bundle = users_image_bundle(&config, image_manager.cache_dir(), &id)?;
                (bundle, None)
            } else {
                // (Its layers are read until the root is made: no removal in between.)
                let _cache_lock = image_manager.hold_cache().await?;
                // Pull the image
                progress("Pulling image...");
                debug!("Pulling image: {}", config.image);
                let policy = config.pull_policy;
                let pulled_image = image_manager.pull_for_start(&config.image, policy).await?;
                for (key, value) in &pulled_image.env {
                    config
                        .env
                        .entry(key.clone())
                        .or_insert_with(|| value.clone());
                }

                // Disk mode: the image's shared ext4 base image is the root (WIN-29).
                if disk_mode(&config) {
                    progress("Preparing disk image...");
                    let bundle =
                        use_disk_image_rootfs(&mut config, &image_manager, &pulled_image, &id)?;
                    (Some(bundle), Some(pulled_image))
                } else {
                    #[cfg(windows)]
                    unreachable!("Windows always boots in disk mode");
                    #[cfg(not(windows))]
                    {
                        // Create OCI bundle directory (empty rootfs)
                        let bundles_dir = image_manager
                            .cache_dir()
                            .join(nanosb_platform::sys::home_dirs::BUNDLES);
                        let bundle = OciBundle::create(&bundles_dir, &id)?;

                        // Extract all layers into the bundle's rootfs, using the golden
                        // rootfs cache (keyed on config_digest) to avoid re-extraction.
                        progress("Preparing rootfs...");
                        debug!("Creating rootfs from {} layers", pulled_image.layers.len());
                        image_manager.create_rootfs(
                            &pulled_image.layers,
                            &bundle.rootfs_path,
                            Some(&pulled_image.config_digest),
                        )?;

                        progress("Generating config...");
                        let oci_config = oci::generate_config(&config, &bundle.rootfs_path);
                        bundle.write_config(&oci_config)?;

                        (Some(bundle), Some(pulled_image))
                    }
                }
            };

            info!("Sandbox {} created successfully", id);

            Ok(Self {
                id,
                config,
                status: SandboxStatus::Ready,
                runtime: None,
                bundle,
                image_manager,
                pulled_image,
                created_at: Utc::now(),
                boot_progress: None,
            })
        }
    }

    /// Get the sandbox ID
    pub fn id(&self) -> &str {
        &self.id
    }

    /// Get the sandbox configuration
    pub fn config(&self) -> &SandboxConfig {
        &self.config
    }

    /// Get a mutable reference to the configuration.
    /// Used by the sandbox layer to set command/gateway before start().
    pub fn config_mut(&mut self) -> &mut SandboxConfig {
        &mut self.config
    }

    /// Get the current status
    pub fn status(&self) -> SandboxStatus {
        self.status
    }

    /// Get the bundle path
    pub fn bundle_path(&self) -> Option<&PathBuf> {
        self.bundle.as_ref().map(|b| &b.path)
    }

    /// Get a reference to the runtime instance (if started).
    pub fn runtime_ref(&self) -> Option<&Runtime> {
        self.runtime.as_ref()
    }

    /// Get the VM process id (if the VM has been spawned).
    pub fn vm_pid(&self) -> Option<i32> {
        self.runtime.as_ref().and_then(|rt| rt.vm_pid(&self.id))
    }

    /// Whether the root is the sandbox's own disk over the image's (`disk_mode`),
    /// set up by the guest agent, and not a directory.
    pub fn has_disk_root(&self) -> bool {
        let rootfs = self.config.rootfs.as_ref();
        rootfs.is_some_and(|rf| rf.source == RootfsSource::DiskImage)
    }

    /// Whether the workload of a VM that has ended ran at all; if not, the
    /// sandbox failed to start.
    pub fn workload_ran(&self) -> bool {
        self.runtime
            .as_ref()
            .is_some_and(|rt| rt.workload_ran(&self.id))
    }

    /// What the last boot's host side wants the user to know: a mount left
    /// out, a copy shared instead of a file.
    pub fn boot_notices(&self) -> Vec<String> {
        let boot = self.runtime.iter().flat_map(|rt| rt.boot_notices(&self.id));
        let pull = self.image_manager.sign_in_notice();
        let older = self.image_manager.older_notice();
        pull.into_iter().chain(older).chain(boot).collect()
    }

    /// Where what the last boot said is, when it is not in this process's log
    /// (see [`crate::runtime::VmDriver::boot_output`]).
    pub fn boot_output(&self) -> Option<crate::runtime::BootOutput> {
        self.runtime
            .as_ref()
            .and_then(|rt| rt.boot_output(&self.id))
    }

    /// Why the guest agent gave up the last boot, when it said so.
    pub fn boot_failure(&self) -> Option<String> {
        self.runtime
            .as_ref()
            .and_then(|rt| rt.boot_failure(&self.id))
    }

    /// What saves the sandbox's work before a stop or kill, without this
    /// sandbox's lock (see [`crate::runtime::WorkSaver`]).
    pub fn saver(&self) -> Option<crate::runtime::WorkSaver> {
        self.runtime.as_ref().map(|rt| rt.saver(&self.id))
    }

    /// See [`crate::runtime::Runtime::workload_ended`].
    pub fn workload_ended(&self) -> Option<(i32, std::time::SystemTime)> {
        self.runtime
            .as_ref()
            .and_then(|rt| rt.workload_ended(&self.id))
    }

    /// What the last save of its work came to (see
    /// [`crate::runtime::WorkState`]).
    pub fn work_state(&self) -> Option<crate::runtime::WorkState> {
        self.runtime.as_ref().and_then(|rt| rt.work_state(&self.id))
    }

    /// Get the VM exit code (if the VM has exited).
    pub fn vm_exit_code(&self) -> Option<i32> {
        self.runtime
            .as_ref()
            .and_then(|rt| rt.vm_exit_code(&self.id))
    }

    /// Get the creation timestamp
    pub fn created_at(&self) -> DateTime<Utc> {
        self.created_at
    }

    fn report_boot(&self, phase: BootPhase) {
        if let Some(cb) = &self.boot_progress {
            cb(BootEvent::phase(phase));
        }
    }

    /// Start the sandbox in next mode with console fds and extra mounts.
    ///
    /// This is the zero-image-customization path. The supervisor provides
    /// console fds and extra mount specs. The VM subprocess inherits the fds.
    pub async fn start_next(
        &mut self,
        console: Option<ConsoleSpec>,
        extra_mounts: Vec<ExtraMount>,
    ) -> Result<()> {
        if self.status != SandboxStatus::Ready && self.status != SandboxStatus::Stopped {
            error!(sandbox_id = %self.id, "Cannot start sandbox in {:?} state", self.status);
            return Err(Error::InvalidState(format!(
                "Cannot start sandbox in {:?} state",
                self.status
            )));
        }

        info!("Starting sandbox {} (next mode)", self.id);

        let runtime = if let Some(ref rt) = self.runtime {
            rt
        } else {
            self.runtime = Some(Runtime::new().await?);
            self.runtime.as_ref().expect("runtime was just assigned")
        };

        // Non-OCI rootfs boots from `config.rootfs`; only an OCI image needs the
        // bundle from `create`. `runtime.create` derives the rootfs path.
        let bundle_path = self.bundle.as_ref().map(|b| b.path.as_path());

        let create_timeout = Duration::from_secs(300);
        let start_timeout = Duration::from_secs(600);

        self.report_boot(BootPhase::Network);
        debug!("Creating VM via runtime");
        timeout(
            create_timeout,
            runtime.create(&self.id, &self.config, bundle_path),
        )
        .await
        .map_err(|_| {
            error!(sandbox_id = %self.id, "Sandbox VM creation timed out after 300s");
            Error::Timeout(300)
        })?
        .inspect_err(|_| {
            self.status = SandboxStatus::Error;
        })?;

        self.report_boot(BootPhase::Vm);
        debug!("Starting VM (next mode) via runtime");
        timeout(
            start_timeout,
            runtime.start_next(&self.id, console, extra_mounts),
        )
        .await
        .map_err(|_| {
            error!(sandbox_id = %self.id, "Sandbox VM start timed out after 600s");
            Error::Timeout(600)
        })?
        .inspect_err(|_| {
            self.status = SandboxStatus::Error;
        })?;

        self.status = SandboxStatus::Running;
        info!("Sandbox {} is now running (next mode)", self.id);
        Ok(())
    }

    /// Start the sandbox
    ///
    /// Creates and boots the VM via libkrun. Gateway communication, SSH
    /// setup, and health checks are handled by the sandbox layer above.
    pub async fn start(&mut self) -> Result<()> {
        if self.status != SandboxStatus::Ready && self.status != SandboxStatus::Stopped {
            error!(sandbox_id = %self.id, "Cannot start sandbox in {:?} state", self.status);
            return Err(Error::InvalidState(format!(
                "Cannot start sandbox in {:?} state",
                self.status
            )));
        }

        if self.config.runtime_mode == RuntimeMode::Next {
            let console = self.config.console.clone();
            let extra_mounts = self.config.extra_mounts.clone();
            return self.start_next(console, extra_mounts).await;
        }

        info!("Starting sandbox {}", self.id);

        // Get or create runtime
        let runtime = if let Some(ref rt) = self.runtime {
            rt
        } else {
            self.runtime = Some(Runtime::new().await?);
            self.runtime.as_ref().expect("runtime was just assigned")
        };

        let bundle_path = self.bundle.as_ref().map(|b| b.path.as_path());

        // --- Create and start the VM ---

        // Timeout must accommodate first-run rootfs creation
        // plus VM boot.
        let create_timeout = Duration::from_secs(300);
        let start_timeout = Duration::from_secs(600);

        debug!("Creating VM via runtime");
        timeout(
            create_timeout,
            runtime.create(&self.id, &self.config, bundle_path),
        )
        .await
        .map_err(|_| {
            error!(sandbox_id = %self.id, "Sandbox VM creation timed out after 300s");
            Error::Timeout(300)
        })?
        .inspect_err(|_| {
            self.status = SandboxStatus::Error;
        })?;

        debug!("Starting VM via runtime");
        timeout(start_timeout, runtime.start(&self.id))
            .await
            .map_err(|_| {
                error!(sandbox_id = %self.id, "Sandbox VM start timed out after 600s");
                Error::Timeout(600)
            })?
            .inspect_err(|_| {
                self.status = SandboxStatus::Error;
            })?;

        self.status = SandboxStatus::Running;
        info!("Sandbox {} is now running", self.id);
        Ok(())
    }

    /// Dynamically forward a guest port to the same host port via gvproxy.
    pub fn expose_port(&self, port: u16) -> std::result::Result<(), String> {
        self.expose_port_to(port, crate::runtime::DEFAULT_GUEST_IP)
    }

    /// Forward a guest port to an explicit remote host inside the guest stack.
    pub fn expose_port_to(&self, port: u16, remote_host: &str) -> std::result::Result<(), String> {
        self.runtime
            .as_ref()
            .ok_or_else(|| "no runtime".to_string())
            .and_then(|r| r.expose_port_to(&self.id, port, remote_host))
    }

    /// Get the guest IP address for this sandbox.
    pub fn guest_ip(&self) -> Option<String> {
        self.runtime.as_ref().and_then(|r| r.guest_ip(&self.id))
    }

    /// Stop the sandbox
    pub async fn stop(&mut self) -> Result<()> {
        if self.status != SandboxStatus::Running {
            return Ok(()); // Already stopped
        }

        info!("Stopping sandbox {}", self.id);

        if let Some(ref runtime) = self.runtime {
            runtime.kill(&self.id).await?;
        }

        self.status = SandboxStatus::Stopped;
        info!("Sandbox {} stopped", self.id);
        Ok(())
    }

    /// Freeze the VM (SIGSTOP). `exec` and console I/O stall until [`resume`].
    pub fn pause(&mut self) -> Result<()> {
        self.runtime_or_err()?.pause(&self.id)
    }

    /// Thaw the VM (SIGCONT).
    pub fn resume(&mut self) -> Result<()> {
        self.runtime_or_err()?.resume(&self.id)
    }

    /// Force-stop the VM immediately (SIGKILL), without the graceful SIGTERM
    /// prelude used by [`stop`].
    pub fn kill(&mut self) -> Result<()> {
        self.runtime_or_err()?
            .stop_vm(&self.id, nanosb_platform::process::StopKind::Force)?;
        self.status = SandboxStatus::Stopped;
        Ok(())
    }

    /// Block until the sandbox reaches a terminal state, returning
    /// `(exit_code, exited_at_ms, state)`.
    pub fn wait(&self, timeout: Option<std::time::Duration>) -> Result<(i32, u64, SandboxStatus)> {
        let deadline = timeout.map(|t| std::time::Instant::now() + t);
        loop {
            if matches!(self.status, SandboxStatus::Stopped | SandboxStatus::Error) {
                let code = self.vm_exit_code().unwrap_or(0);
                return Ok((code, 0, self.status));
            }
            if let Some(d) = deadline {
                if std::time::Instant::now() > d {
                    return Err(Error::Timeout(0));
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
    }

    fn runtime_or_err(&self) -> Result<&Runtime> {
        self.runtime
            .as_ref()
            .ok_or_else(|| Error::InvalidState("no runtime".to_string()))
    }

    /// Destroy the sandbox and clean up all resources
    pub async fn destroy(mut self) -> Result<()> {
        info!("Destroying sandbox {}", self.id);

        // Stop if running
        if self.status == SandboxStatus::Running {
            if let Err(e) = self.stop().await {
                warn!("Failed to stop sandbox {} during destroy: {}", self.id, e);
            }
        }

        // Delete from runtime
        if let Some(ref runtime) = self.runtime {
            if let Err(e) = runtime.delete(&self.id).await {
                warn!("Failed to delete sandbox {} from runtime: {}", self.id, e);
            }
        }

        // Remove the bundle directory.
        if let Some(bundle) = self.bundle.take() {
            if let Err(e) = bundle.remove() {
                warn!("Failed to remove bundle directory: {}", e);
            }
        }

        info!("Sandbox {} destroyed", self.id);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn test_sandbox_status() {
        assert_eq!(SandboxStatus::default(), SandboxStatus::Creating);
    }

    #[test]
    fn test_sandbox_config_with_project_field() {
        let config = SandboxConfig::builder()
            .name("test-project")
            .image("alpine")
            .project("/tmp/test", None)
            .build();
        assert!(config.project.is_some());
    }
}
