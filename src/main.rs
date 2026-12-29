//! Nanosandbox CLI
//!
//! A command-line interface for managing VM-based sandboxes.

pub use nanosb_cli::supervisor;

mod cli {
    use clap::{CommandFactory, FromArgMatches, Parser, Subcommand, ValueEnum};
    use colored::Colorize;
    use indicatif::{ProgressBar, ProgressStyle};
    use sandbox::{normalize_image, ImageManager};
    use std::time::Duration;
    use tabled::{Table, Tabled};
    use tracing::error;

    use crate::supervisor::client::SupervisorClient;

    /// Output format for commands
    #[derive(Debug, Clone, Copy, ValueEnum, Default)]
    pub enum OutputFormat {
        #[default]
        Text,
        Json,
    }

    #[derive(Parser)]
    #[command(name = "nanosb")]
    #[command(about = "Nanosandbox - VM-based sandbox management", long_about = None)]
    #[command(version)]
    pub struct Cli {
        #[command(subcommand)]
        pub command: Option<Commands>,

        /// Output format (text, json)
        #[arg(long, default_value = "text", global = true)]
        pub format: OutputFormat,

        /// Verbose output
        #[arg(short, long, global = true)]
        pub verbose: bool,

        /// Project directory to mount into sandboxes
        #[arg(long, global = true)]
        pub project: Option<String>,

        /// Path to sandbox.yml config file or directory containing one.
        /// Can be specified multiple times to load from multiple configs.
        #[arg(long = "config", global = true)]
        pub configs: Vec<String>,

        /// Start only the named sandbox from the config file (instead of all).
        #[arg(long, global = true)]
        pub sandbox: Option<SandboxName>,

        /// Override CPU cores for all sandboxes from config
        #[arg(long, global = true)]
        pub cpus: Option<u32>,

        /// Override memory (MB) for all sandboxes from config
        #[arg(long, global = true)]
        pub memory: Option<u32>,

        /// Override timeout (seconds) for all sandboxes from config
        #[arg(long, global = true)]
        pub timeout: Option<u32>,

        /// Override per-sandbox disk quota (MB) for all sandboxes from config
        #[arg(long, global = true)]
        pub disk: Option<u64>,

        /// Override max processes for all sandboxes from config
        #[arg(long, global = true)]
        pub max_pids: Option<u32>,

        /// Agent permission level: default, accept-edits, allow-all
        #[arg(long, global = true)]
        pub permissions: Option<String>,

        /// Environment variables (KEY=VALUE) injected into all sandboxes
        #[arg(short = 'e', long = "env", global = true)]
        pub env: Vec<String>,

        /// Read environment variables from a file (one KEY=VALUE per line)
        #[arg(long = "env-file", global = true)]
        pub env_file: Vec<String>,

        /// Resume the most recent saved session for this project
        #[arg(
            short = 'r',
            long = "resume",
            global = true,
            conflicts_with = "session"
        )]
        pub resume: bool,

        /// Resume a specific session id from history
        #[arg(long, global = true)]
        pub session: Option<String>,
    }

    /// The value of an argument that names a sandbox: text that is no name never
    /// becomes one, and a command takes nothing else.
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct SandboxName(String);

    impl std::str::FromStr for SandboxName {
        type Err = String;

        fn from_str(name: &str) -> Result<Self, String> {
            nanosb_protocol::check_sandbox_name(name).map_err(|e| e.message)?;
            Ok(Self(name.to_string()))
        }
    }

    impl std::ops::Deref for SandboxName {
        type Target = str;

        fn deref(&self) -> &str {
            &self.0
        }
    }

    impl From<&SandboxName> for String {
        fn from(name: &SandboxName) -> Self {
            name.0.clone()
        }
    }

    impl std::fmt::Display for SandboxName {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str(self)
        }
    }

    /// [`SandboxName`], or the exact name of a sandbox that is there and whose name
    /// is refused now: what only stops or removes it takes that too, or nothing
    /// could.
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct ExistingName(String);

    impl std::str::FromStr for ExistingName {
        type Err = String;

        fn from_str(name: &str) -> Result<Self, String> {
            let there =
                || nanosb_protocol::folder_named(&nanosb_host::supervisor::sandboxes_root(), name);
            match nanosb_protocol::check_sandbox_name(name) {
                Err(e) if there().is_none() => Err(e.message),
                _ => Ok(Self(name.to_string())),
            }
        }
    }

    impl ExistingName {
        /// The sandbox of that name.
        pub fn client(&self) -> nanosb_host::supervisor::client::SupervisorClient {
            use nanosb_host::supervisor::client::SupervisorClient;
            let root = nanosb_host::supervisor::sandboxes_root();
            match nanosb_protocol::folder_named(&root, self) {
                Some(dir) => SupervisorClient::at(dir),
                None => SupervisorClient::new(self),
            }
        }
    }

    impl std::ops::Deref for ExistingName {
        type Target = str;

        fn deref(&self) -> &str {
            &self.0
        }
    }

    impl std::fmt::Display for ExistingName {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str(self)
        }
    }

    #[derive(Subcommand)]
    pub enum Commands {
        /// Hidden supervisor subcommand (spawned by the CLI).
        #[command(hide = true)]
        #[clap(name = "__supervise")]
        Supervise {
            /// Sandbox name
            sandbox_name: SandboxName,
            /// JSON-serialized SandboxConfig
            config_json: String,
            /// JSON-serialized extra mounts
            #[arg(long, default_value = "[]")]
            extra_mounts_json: String,
            /// Timeout in seconds
            #[arg(long, default_value = "3600")]
            timeout_secs: u64,
            /// Run in the caller's process tree (no setsid / daemonize).
            #[arg(long)]
            foreground: bool,
        },

        /// Spawn a supervisor for a sandbox spec in the caller's process tree
        /// (host-side / shim entrypoint). Prints the child supervisor pid.
        #[clap(name = "supervise")]
        HostSupervise {
            /// Run in the foreground (do not daemonize).
            #[arg(long)]
            foreground: bool,
            /// Sandbox name.
            #[arg(long)]
            name: SandboxName,
            /// Path to a SandboxSpec JSON file, or '-' to read stdin.
            #[arg(long)]
            spec: String,
        },

        /// View sandbox console logs
        Logs {
            /// Sandbox name
            sandbox: SandboxName,
            /// Follow log output (like tail -f)
            #[arg(short, long)]
            follow: bool,
            /// Number of bytes to show from the end
            #[arg(long)]
            tail: Option<usize>,
        },

        /// Attach to a sandbox console
        Attach {
            /// Sandbox name
            sandbox: SandboxName,
        },

        /// Apply a sandbox.yml manifest (declarative create/recreate)
        Apply {
            /// Path to sandbox.yml or a directory containing one
            #[arg(short = 'f', long = "file", default_value = "sandbox.yml")]
            file: String,
            /// Delete sandboxes that are no longer in the manifest
            #[arg(long)]
            prune: bool,
            /// Recreate sandboxes even when their config is unchanged
            #[arg(long)]
            force: bool,
            /// Show what would change without applying
            #[arg(long = "dry-run")]
            dry_run: bool,
            /// Apply only the named sandbox
            #[arg(long)]
            sandbox: Option<SandboxName>,
            /// Don't ask, also when files of a sandbox end with its run: one that
            /// v0.3.0 started has its disk only while it runs. Without a terminal
            /// nothing is asked; a script that has one (`ssh -t`) needs this
            #[arg(long)]
            yes: bool,
        },

        /// Restart a sandbox from its saved config (recreate)
        Restart {
            /// Sandbox name
            sandbox: SandboxName,

            /// A variable of its environment, for a stopped sandbox: values are not
            /// saved. KEY=VALUE, or KEY to take it from this shell
            #[arg(short, long = "env", value_name = "KEY[=VALUE]")]
            env: Vec<String>,

            /// Load variables of its environment from a file, for a stopped sandbox
            #[arg(long = "env-file")]
            env_file: Option<String>,

            /// Start without the variables whose values cannot be found again
            #[arg(long)]
            allow_no_env: bool,

            /// Give a sandbox whose own disk is damaged a new one. Packages and
            /// other files on the disk are lost; its state is kept. Also one whose
            /// disk was made over another disk image than its root is now, or is
            /// larger than its `disk` says now: that disk stays in the sandbox's
            /// folder
            #[arg(long)]
            new_disk: bool,

            /// With --new-disk: also when that disk may have work the project
            /// lacks (Windows): that work is lost
            #[arg(long, requires = "new_disk")]
            discard_unsaved: bool,

            /// The folder `nanosb apply` was run in, for a sandbox of which an
            /// earlier version saved relative paths: saves the whole paths.
            /// Again with another folder, to correct it
            #[arg(long, value_name = "FOLDER")]
            from: Option<std::path::PathBuf>,

            /// With --from: also when the sandbox.yml it was applied from is not
            /// there
            #[arg(long, requires = "from")]
            yes: bool,
        },

        /// Show a sandbox's state, config, and mounts
        Describe {
            /// Sandbox name
            sandbox: SandboxName,
        },

        /// Pull an image from a registry
        Pull {
            /// Image reference (e.g., alpine:3.19, ghcr.io/user/image:tag)
            image: String,
        },

        /// List cached images
        Images,

        /// Run a command in a new sandbox
        Run {
            /// Image to use
            image: String,

            /// Name for the sandbox (optional)
            #[arg(long)]
            name: Option<SandboxName>,

            /// CPU cores to allocate
            #[arg(long, default_value = "2")]
            cpus: u32,

            /// Memory in MB
            #[arg(long, default_value = "4096")]
            memory: u32,

            /// Environment variables (KEY=VALUE)
            #[arg(short = 'e', long = "env")]
            env: Vec<String>,

            /// Read environment variables from a file
            #[arg(long = "env-file")]
            env_file: Option<String>,

            /// Forward host port to guest. Format: HOST:GUEST or PORT (same on both).
            /// Repeatable. Example: --port 1455 --port 8080:80
            #[arg(short = 'p', long = "port")]
            ports: Vec<String>,

            /// Attach a shared volume. Format: NAME:/PATH, or NAME:/PATH:ro to
            /// only read it. Repeatable. Make one with `nanosb volume create`.
            #[arg(long = "volume", value_parser = nanosb_cli::volume_cli::parse_attach)]
            volumes: Vec<nanosb_protocol::MountSpec>,

            /// Timeout in seconds (default: 600)
            #[arg(long, default_value = "600")]
            timeout: u32,

            /// Per-sandbox disk quota in MB (0 = unlimited)
            #[arg(long, default_value = "0")]
            disk: u64,

            /// Max processes in the guest (0 = default 512)
            #[arg(long, default_value = "0")]
            max_pids: u32,

            /// Run agent commands as root inside the sandbox VM
            #[arg(long)]
            run_as_root: bool,

            /// Run the command as this guest user (UID, UID:GID, or username)
            #[arg(long)]
            user: Option<String>,

            /// Home directory to set for the guest command (default: /home/<user>)
            #[arg(long)]
            home: Option<String>,

            /// Working directory for the guest command (default: the guest home)
            #[arg(long)]
            workdir: Option<String>,

            /// Enable the host↔guest exec channel (vsock) for `nanosb exec`.
            ///
            /// Injects the exec agent into the guest and bridges a host socket
            /// at ~/.nanosandbox/sandboxes/<name>/exec.sock. Off by default.
            #[arg(long = "exec")]
            exec: bool,

            /// Stream the sandbox console to stdout (like tail -f)
            #[arg(short, long)]
            follow: bool,

            /// Start the sandbox in the background: print its name once it is
            /// running and return (use `nanosb logs`, `exec`, `stop`)
            #[arg(short = 'd', long, conflicts_with = "follow")]
            detach: bool,

            /// Command to run
            #[arg(trailing_var_arg = true)]
            command: Vec<String>,
        },

        /// Execute a command in a running sandbox (requires --exec at start)
        Exec {
            /// Sandbox name
            sandbox: SandboxName,

            /// Run through `/bin/sh -c` (interpret shell syntax)
            #[arg(long)]
            shell: bool,

            /// Allocate a PTY (interactive programs; implies streaming)
            #[arg(short = 't', long)]
            tty: bool,

            /// Stream output as it is produced
            #[arg(short, long)]
            follow: bool,

            /// Command to run
            #[arg(trailing_var_arg = true)]
            command: Vec<String>,
        },

        /// List sandboxes
        Ps {
            /// Show all sandboxes (including stopped)
            #[arg(short, long)]
            all: bool,
        },

        /// Stop a running sandbox
        Stop {
            /// Sandbox name
            // (Its own id: the global `--sandbox` has this field's, and another type.)
            #[arg(id = "existing", value_name = "SANDBOX")]
            sandbox: ExistingName,

            /// Don't ask, also when files of the sandbox end with its run: one that
            /// v0.3.0 started has its disk only while it runs. Without a terminal
            /// nothing is asked; a script that has one (`ssh -t`) needs this
            #[arg(long)]
            yes: bool,
        },

        /// Pause a running sandbox (freeze the guest)
        Pause {
            /// Sandbox name
            sandbox: SandboxName,
        },

        /// Resume a paused sandbox
        Resume {
            /// Sandbox name
            sandbox: SandboxName,
        },

        /// Remove a sandbox
        #[command(alias = "delete")]
        Rm {
            /// Sandbox name
            // (Its own id: the global `--sandbox` has this field's, and another type.)
            #[arg(id = "existing", value_name = "SANDBOX")]
            sandbox: ExistingName,

            /// Force removal (stop if running)
            #[arg(short, long)]
            force: bool,

            /// Remove it also when its project is on the sandbox's own disk
            /// (Windows): what was not saved, or git ignores, is lost
            #[arg(long)]
            discard_unsaved: bool,
        },

        /// Check runtime prerequisites
        Doctor,

        /// Show host capacity, admission budget, and current resource usage
        Capacity,

        /// Clean up stale project clones and list nanosb branches
        Cleanup {
            /// Project directory (defaults to current directory)
            #[arg(long)]
            project: Option<String>,
            /// Only this clone, e.g. one kept when it could not be saved.
            /// With --project it is found even after the project was moved
            #[arg(long, value_name = "PATH")]
            clone: Option<String>,
            /// With --clone: save it however large it is and however long that
            /// takes. All checks of what the sandbox wrote stay
            #[arg(long, default_value_t = false, requires = "clone")]
            no_limits: bool,
            /// Show what would be cleaned without removing anything
            #[arg(long, default_value_t = false)]
            dry_run: bool,
        },

        /// List saved nanosb sessions for a project
        Sessions {
            /// Project directory (defaults to current directory)
            #[arg(long)]
            project: Option<String>,
        },

        /// Manage the image and blob cache
        Cache {
            #[command(subcommand)]
            action: CacheAction,
        },

        /// Volumes that outlive sandboxes: make, save, go back, copy, remove
        Volume {
            #[command(subcommand)]
            action: VolumeAction,
        },

        /// Share volumes with Nanosandbox Cloud. Off until you turn it on
        Cloud {
            #[command(subcommand)]
            action: CloudAction,
        },

        /// List registered projects
        Projects,

        /// Remove a project from the registry
        ProjectsForget {
            /// Path to the project to forget
            path: String,
        },

        /// Reclaim disk: dead supervisor dirs, unreferenced clones, expired sessions
        Gc {
            /// Show what would be removed without deleting anything
            #[arg(long, default_value_t = false)]
            dry_run: bool,
        },
    }
    #[derive(Subcommand)]
    pub enum CacheAction {
        /// Remove unused cache data to reclaim disk space
        Prune {
            /// Remove ALL cached data including blobs (full cache reset)
            #[arg(long)]
            all: bool,
        },
    }

    #[derive(Subcommand)]
    pub enum VolumeAction {
        /// Make a shared volume: a disk that goes from sandbox to sandbox
        Create {
            /// Its name
            name: String,
            /// The size of the disk, such as 512m or 16g. It takes only the
            /// space of what is written to it.
            #[arg(long, default_value = nanosb_cli::volume_cli::DEFAULT_SIZE, value_parser = nanosb_cli::volume_cli::parse_size)]
            size: u64,
        },
        /// List the volumes of this device
        Ls,
        /// Save the present content as a version that is kept
        Save { name: String },
        /// List the saved versions, newest first
        Versions { name: String },
        /// Go back to a saved version. The present content is saved first.
        Restore {
            name: String,
            /// The id of the version (`nanosb volume versions`)
            version: String,
        },
        /// Make a new shared volume with the present content of another one, which
        /// can also be a folder or a disk image and stays as it is
        Copy {
            name: String,
            new_name: String,
            /// The size of the new disk when the other one is a folder or a disk
            /// image (default: 16g)
            #[arg(long, value_parser = nanosb_cli::volume_cli::parse_size)]
            size: Option<u64>,
        },
        /// Make the disk of a shared volume larger. No sandbox may use it
        Grow {
            name: String,
            /// The new size, such as 32g. A disk never gets smaller.
            #[arg(value_parser = nanosb_cli::volume_cli::parse_size)]
            size: u64,
        },
        /// List the files in a shared volume whose names are known for secrets,
        /// such as keys, tokens and .env files. Nothing is opened or changed
        Secrets { name: String },
        /// Remove a volume with its saved versions
        Rm { name: String },
        /// Link a volume to the cloud: it is saved there now and at each stop
        Link {
            name: String,
            /// Its name in the cloud, when it should have another one
            #[arg(long = "as", value_name = "NAME")]
            cloud_name: Option<String>,
            /// Without the question
            #[arg(short, long)]
            yes: bool,
        },
        /// End the link. The volume stays on this device and in the cloud.
        Unlink { name: String },
        /// Save a linked volume to the cloud now
        Push {
            name: String,
            /// Then let the cloud or another device continue. The volume cannot be
            /// used here until it is pulled.
            #[arg(long)]
            hand_over: bool,
        },
        /// Continue a volume of the cloud on this device
        Pull {
            /// Its name on this device, or its id in the cloud when it is not here yet
            volume: String,
            /// Its name on this device, when it is not here yet
            #[arg(long = "as", value_name = "NAME")]
            new_name: Option<String>,
            /// Take it from another device that cannot be reached. What that device
            /// has not saved stays there, as a volume of its own.
            #[arg(long)]
            take_over: bool,
        },
    }

    #[derive(Subcommand)]
    pub enum CloudAction {
        /// Show whether this device shares, and the volumes that are linked
        Status,
        /// Turn sharing on or off for this device. Off stops it at once.
        Sharing { switch: Switch },
    }

    #[derive(Clone, Copy, PartialEq, Eq, ValueEnum)]
    pub enum Switch {
        On,
        Off,
    }

    #[derive(Tabled)]
    struct VolumeRow {
        #[tabled(rename = "NAME")]
        name: String,
        #[tabled(rename = "KIND")]
        kind: &'static str,
        #[tabled(rename = "SIZE")]
        size: String,
        #[tabled(rename = "CLOUD")]
        cloud: String,
    }

    #[derive(Tabled)]
    struct VersionRow {
        #[tabled(rename = "VERSION")]
        id: String,
        #[tabled(rename = "SAVED")]
        saved: String,
        #[tabled(rename = "WHY")]
        why: &'static str,
    }

    /// Image info for table display
    #[derive(Tabled)]
    struct ImageRow {
        #[tabled(rename = "REPOSITORY")]
        repository: String,
        #[tabled(rename = "TAG")]
        tag: String,
        #[tabled(rename = "SIZE")]
        size: String,
        #[tabled(rename = "PULLED")]
        pulled: String,
    }

    /// Sandbox info for table display
    #[derive(Tabled)]
    struct SandboxRow {
        #[tabled(rename = "ID")]
        id: String,
        #[tabled(rename = "NAME")]
        name: String,
        #[tabled(rename = "IMAGE")]
        image: String,
        #[tabled(rename = "STATUS")]
        status: String,
        #[tabled(rename = "CREATED")]
        created: String,
    }

    /// Supervised (next-mode) sandbox info for table display.
    struct SupervisedSandboxRow {
        name: String,
        image: String,
        status: String,
        /// Exit code of a stopped/error sandbox (shown as `Stopped (143)`).
        exit_code: Option<i32>,
        created: String,
    }

    /// Saved session info for table display
    #[derive(Tabled)]
    struct SessionRow {
        #[tabled(rename = "ID")]
        id: String,
        #[tabled(rename = "UPDATED_AT")]
        updated_at: String,
        #[tabled(rename = "UPDATED")]
        updated: String,
        #[tabled(rename = "PANELS")]
        panels: usize,
        #[tabled(rename = "SUMMARY")]
        summary: String,
    }

    /// Format bytes to human readable
    fn format_bytes(bytes: u64) -> String {
        const KB: u64 = 1024;
        const MB: u64 = KB * 1024;
        const GB: u64 = MB * 1024;

        if bytes >= GB {
            format!("{:.1} GB", bytes as f64 / GB as f64)
        } else if bytes >= MB {
            format!("{:.1} MB", bytes as f64 / MB as f64)
        } else if bytes >= KB {
            format!("{:.1} KB", bytes as f64 / KB as f64)
        } else {
            format!("{} B", bytes)
        }
    }

    /// Format duration to human readable
    fn format_duration(duration: chrono::Duration) -> String {
        let seconds = duration.num_seconds();
        if seconds < 60 {
            format!("{} seconds ago", seconds)
        } else if seconds < 3600 {
            format!("{} minutes ago", seconds / 60)
        } else if seconds < 86400 {
            format!("{} hours ago", seconds / 3600)
        } else {
            format!("{} days ago", seconds / 86400)
        }
    }

    /// Create a progress bar for image pulling
    fn create_pull_progress() -> ProgressBar {
        let pb = ProgressBar::new_spinner();
        pb.set_style(
            ProgressStyle::default_spinner()
                .template("{spinner:.green} {msg}")
                .unwrap(),
        );
        pb.enable_steady_tick(Duration::from_millis(100));
        pb
    }

    /// `--sandbox <name>` picks sandboxes of a file, for the TUI and `apply`. Any other
    /// command would ignore it, and `rm box --sandbox other` remove `box`.
    pub(super) fn sandbox_flag_is_used(
        matches: &clap::ArgMatches,
        mut args: impl Iterator<Item = String>,
    ) -> Result<(), clap::Error> {
        let Some((name, given)) = matches.subcommand().filter(|(name, _)| *name != "apply") else {
            return Ok(());
        };
        let mut cli = Cli::command();
        let command = cli.find_subcommand_mut(name);
        // (That of a command's own sandbox has the same id.)
        let own = command.as_ref().is_some_and(|c| {
            let mut own = c.get_arguments();
            own.any(|a| a.get_id() == "sandbox")
        });
        let after =
            !own && given.value_source("sandbox") == Some(clap::parser::ValueSource::CommandLine);
        let is_flag = |a: &String| a == "--sandbox" || a.starts_with("--sandbox=");
        let before = args.by_ref().take_while(|a| a != name).any(|a| is_flag(&a));
        if !after && !before {
            return Ok(());
        }
        let why = format!("`nanosb {name}` takes no --sandbox: name the sandbox itself");
        Err(cli.error(clap::error::ErrorKind::ArgumentConflict, why))
    }

    /// Run the CLI
    pub async fn run() -> anyhow::Result<()> {
        let matches = Cli::command().get_matches();
        if let Err(why) = sandbox_flag_is_used(&matches, std::env::args()) {
            why.exit();
        }
        let cli = Cli::from_arg_matches(&matches).unwrap_or_else(|e| e.exit());
        nanosb_host::forks::settle(&crate::supervisor::sandboxes_root());

        // Initialize logging:
        // - File: always writes to ~/.nanosandbox/logs/nanosb.YYYY-MM-DD (daily rotation)
        // - File level: WARN by default, override with NANOSB_LOG=debug|info|trace
        // - Stderr: only when --verbose (always debug level)
        // - Old logs (>7 days) are cleaned up on startup
        // The _log_guard must be held alive for the duration of the program.
        let _log_guard: Option<tracing_appender::non_blocking::WorkerGuard>;

        {
            use tracing_subscriber::layer::SubscriberExt;
            use tracing_subscriber::util::SubscriberInitExt;
            use tracing_subscriber::{fmt, EnvFilter, Layer};

            let logs_dir = logs_dir();
            let file_setup = if let Err(e) = std::fs::create_dir_all(&logs_dir) {
                eprintln!(
                    "Warning: could not create logs directory {}: {}",
                    logs_dir.display(),
                    e
                );
                None
            } else {
                cleanup_old_logs(&logs_dir, 7);
                let file_appender = tracing_appender::rolling::daily(&logs_dir, "nanosb");
                let (non_blocking, guard) = tracing_appender::non_blocking(file_appender);
                Some((non_blocking, guard))
            };

            if let Some((file_writer, guard)) = file_setup {
                _log_guard = Some(guard);

                // In TUI mode (cli.command is None) we can't write to stderr —
                // it corrupts the ratatui alternate screen. So default to info
                // there to capture the SSE/exec diagnostics. For command mode,
                // keep warn so we don't spam the file unnecessarily.
                let default_level = if cli.command.is_none() {
                    "info"
                } else {
                    "warn"
                };
                let file_level = std::env::var("NANOSB_LOG")
                    .ok()
                    .filter(|v| !v.is_empty())
                    .unwrap_or_else(|| default_level.to_string());
                // Use a global default level so that ALL crates (including
                // nanosb_cli) are captured.  Previous per-crate filters

                let file_filter = file_level.clone();
                let file_layer = fmt::layer()
                    .with_writer(file_writer)
                    .with_ansi(false)
                    .with_filter(EnvFilter::new(&file_filter));

                // Only attach a stderr layer when there's a command AND --verbose.
                // TUI must never write to stderr (it breaks the alternate screen).
                if cli.command.is_some() && cli.verbose {
                    let stderr_layer =
                        fmt::layer()
                            .with_writer(std::io::stderr)
                            .with_filter(EnvFilter::new(
                                "runtime=debug,nanosb_cli=debug,nanosb=debug,sandbox=debug",
                            ));

                    tracing_subscriber::registry()
                        .with(file_layer)
                        .with(stderr_layer)
                        .init();
                } else {
                    tracing_subscriber::registry().with(file_layer).init();
                }
            } else {
                _log_guard = None;
                if cli.command.is_some() && cli.verbose {
                    tracing_subscriber::fmt()
                        .with_env_filter(
                            "runtime=debug,nanosb_cli=debug,nanosb=debug,sandbox=debug",
                        )
                        .init();
                } else {
                    let _ = env_logger::Builder::from_env(
                        env_logger::Env::default().default_filter_or("off"),
                    )
                    .try_init();
                }
            }
        }

        match cli.command {
            None => {
                // Collect config file paths.
                let mut config_paths: Vec<std::path::PathBuf> =
                    cli.configs.iter().map(std::path::PathBuf::from).collect();

                // Auto-detect sandbox.yml in CWD.
                let cwd = std::env::current_dir()?;
                if sandbox::find_sandbox_file(&cwd).is_some()
                    && !sandbox::sandbox_file_listed(&config_paths, &cwd)
                {
                    config_paths.insert(0, cwd.clone());
                }

                // Also auto-detect sandbox.yml in --project path.
                if let Some(ref project) = cli.project {
                    let project_dir = std::path::PathBuf::from(project);
                    if sandbox::find_sandbox_file(&project_dir).is_some()
                        && !sandbox::sandbox_file_listed(&config_paths, &project_dir)
                    {
                        config_paths.push(project_dir);
                    }
                }

                // Load and resolve sandbox configs.
                let mut sandbox_configs = if config_paths.is_empty() {
                    Vec::new()
                } else {
                    sandbox::load_sandbox_files(&config_paths)
                        .map_err(|e| anyhow::anyhow!("{}", e))?
                };

                // Build runtime-only env pool for this invocation.
                // Source order: auto .env, then --env-file, then --env.
                let mut runtime_env: Vec<(String, String)> = Vec::new();

                // Auto-load .env from CWD when present.
                if let Ok(cwd) = std::env::current_dir() {
                    let env_path = cwd.join(".env");
                    if env_path.exists() {
                        let auto_env_files = vec![env_path.to_string_lossy().to_string()];
                        let auto_env = parse_env_vars(&[], &auto_env_files)?;
                        runtime_env.extend(auto_env);
                    }
                }

                // Parse --env and --env-file into key-value pairs.
                // These are runtime-only for TUI mode and never persisted.
                let cli_env = parse_env_vars(&cli.env, &cli.env_file)?;
                runtime_env.extend(cli_env.iter().cloned());

                // Parse --permissions flag.
                let cli_permissions = cli
                    .permissions
                    .as_deref()
                    .map(|s| s.parse::<sandbox::Permissions>())
                    .transpose()
                    .map_err(|e| {
                        error!("Failed to parse --permissions flag: {}", e);
                        anyhow::anyhow!("{}", e)
                    })?;

                // Apply CLI flag overrides (merge step 4).
                sandbox::apply_cli_overrides(
                    &mut sandbox_configs,
                    cli.cpus,
                    cli.memory,
                    cli.timeout,
                    cli.disk,
                    cli.max_pids,
                    cli_permissions,
                    &[],
                );

                let mut runtime_env_pool = std::collections::HashMap::new();
                for (k, v) in runtime_env {
                    runtime_env_pool.insert(k, v);
                }

                // Filter to a single sandbox if --sandbox is specified.
                let sandbox_configs = if let Some(ref name) = cli.sandbox {
                    let filtered: Vec<_> = sandbox_configs
                        .into_iter()
                        .filter(|(key, config)| **key == **name || *config.sandbox.name == **name)
                        .collect();
                    if filtered.is_empty() {
                        error!("Sandbox '{}' not found in config files", name);
                        anyhow::bail!("Sandbox '{}' not found in config files", name);
                    }
                    filtered
                } else {
                    sandbox_configs
                };

                #[cfg(feature = "tui")]
                {
                    // Always use CWD as project path so non-git directories get session
                    // persistence and project mounting (git is initialised in source on first use).
                    let project_path = cli
                        .project
                        .map(std::path::PathBuf::from)
                        .or_else(|| std::env::current_dir().ok());

                    let session_start = if let Some(session_id) = cli.session {
                        nanosb_cli::tui::run::SessionStartMode::ResumeById(session_id)
                    } else if cli.resume {
                        nanosb_cli::tui::run::SessionStartMode::ResumeLatest
                    } else {
                        nanosb_cli::tui::run::SessionStartMode::Fresh
                    };

                    nanosb_cli::tui::run::run_tui(
                        project_path,
                        sandbox_configs,
                        session_start,
                        runtime_env_pool,
                    )
                    .await
                }
                #[cfg(not(feature = "tui"))]
                {
                    let _ = (&sandbox_configs, &runtime_env_pool);
                    anyhow::bail!(
                        "TUI support is not compiled in this build; use a subcommand (e.g. `nanosb run`)"
                    )
                }
            }
            Some(Commands::Supervise { .. }) => {
                anyhow::bail!(
                    "__supervise must be invoked directly (handled before runtime startup)"
                )
            }
            Some(Commands::Logs {
                sandbox,
                follow,
                tail,
            }) => cmd_logs(&sandbox, follow, tail, cli.verbose).await,
            Some(Commands::Attach { sandbox }) => cmd_attach(&sandbox).await,
            Some(Commands::Apply {
                file,
                prune,
                force,
                dry_run,
                sandbox,
                yes,
            }) => {
                cmd_apply(
                    &file,
                    prune,
                    force,
                    dry_run,
                    sandbox.as_ref(),
                    yes,
                    cli.format,
                    cli.verbose,
                )
                .await
            }
            Some(Commands::Restart {
                sandbox,
                env,
                env_file,
                allow_no_env,
                new_disk,
                discard_unsaved,
                from,
                yes,
            }) => {
                cmd_restart(
                    &sandbox,
                    &env,
                    env_file.as_deref(),
                    allow_no_env,
                    new_disk,
                    discard_unsaved,
                    from.as_deref().map(|folder| (folder, yes)),
                    cli.verbose,
                )
                .await
            }
            Some(Commands::Describe { sandbox }) => cmd_describe(&sandbox).await,
            Some(Commands::Pull { image }) => cmd_pull(&image, cli.format, cli.verbose).await,
            Some(Commands::Images) => cmd_images(cli.format).await,
            Some(Commands::Run {
                image,
                name,
                cpus,
                memory,
                env,
                env_file,
                ports,
                volumes,
                timeout,
                disk,
                max_pids,
                run_as_root,
                user,
                home,
                workdir,
                exec,
                follow,
                detach,
                command,
            }) => {
                let port_pairs = parse_port_specs(&ports)?;
                let user = user.or_else(|| run_as_root.then(|| "0".to_string()));
                cmd_run(
                    &image,
                    name,
                    cpus,
                    memory,
                    &env,
                    env_file.as_deref(),
                    &port_pairs,
                    &volumes,
                    timeout,
                    disk,
                    max_pids,
                    user.as_deref(),
                    home.as_deref(),
                    workdir.as_deref(),
                    exec,
                    follow,
                    detach,
                    &command,
                    cli.format,
                    cli.verbose,
                )
                .await
            }
            Some(Commands::Exec {
                sandbox,
                shell,
                tty,
                follow,
                command,
            }) => cmd_exec(&sandbox, shell, tty, follow, &command).await,
            Some(Commands::Ps { all }) => cmd_ps(all, cli.format).await,
            Some(Commands::Stop { sandbox, yes }) => cmd_stop(&sandbox, yes, cli.verbose).await,
            Some(Commands::Pause { sandbox }) => cmd_pause(&sandbox, cli.verbose).await,
            Some(Commands::Resume { sandbox }) => cmd_resume(&sandbox, cli.verbose).await,
            Some(Commands::Rm {
                sandbox,
                force,
                discard_unsaved,
            }) => cmd_rm(&sandbox, force, discard_unsaved).await,
            Some(Commands::Doctor) => cmd_doctor(cli.format).await,
            Some(Commands::Capacity) => cmd_capacity(cli.format).await,
            Some(Commands::Cleanup {
                project,
                clone,
                no_limits,
                dry_run,
            }) => {
                if no_limits {
                    sandbox::clone_worker::lift_limits();
                }
                cmd_cleanup(project.as_deref(), clone.as_deref(), dry_run).await
            }
            Some(Commands::Sessions { project }) => {
                cmd_sessions(project.as_deref(), cli.format).await
            }
            Some(Commands::Cache { action }) => match action {
                CacheAction::Prune { all } => cmd_cache_prune(all, cli.format).await,
            },
            Some(Commands::Volume { action }) => cmd_volume(action, cli.format),
            Some(Commands::Cloud { action }) => cmd_cloud(action, cli.format),
            Some(Commands::Projects) => cmd_projects(cli.format).await,
            Some(Commands::ProjectsForget { path }) => cmd_projects_forget(&path, cli.format).await,
            Some(Commands::HostSupervise {
                foreground,
                name,
                spec,
            }) => cmd_supervise(&name, &spec, foreground).await,
            Some(Commands::Gc { dry_run }) => cmd_gc(dry_run).await,
        }
    }

    /// Pull an image from a registry
    /// View sandbox console logs (works for running and stopped sandboxes).
    async fn cmd_logs(
        sandbox_name: &SandboxName,
        follow: bool,
        tail: Option<usize>,
        verbose: bool,
    ) -> anyhow::Result<()> {
        use std::io::Write;

        let client = SupervisorClient::new(sandbox_name);
        let log_path = client.console_log_path();

        if !log_path.exists() {
            anyhow::bail!(
                "no console log for '{}' (expected {})",
                sandbox_name,
                log_path.display()
            );
        }

        use nanosb_host::supervisor::log_tail::LogTail;
        let mut log = match (follow, tail) {
            (_, Some(n)) => LogTail::last(log_path.clone(), n as u64)?,
            (true, None) => LogTail::last(log_path.clone(), 64 * 1024)?,
            (false, None) => LogTail::new(log_path.clone()),
        };
        let show = |text: String| {
            print!("{}", crate::strip_terminal_escapes(&text));
            std::io::stdout().flush().ok();
        };
        show(log.read()?);
        if !follow {
            return Ok(());
        }
        if verbose {
            eprintln!("(following {} — Ctrl-C to stop)", log_path.display());
        }
        loop {
            tokio::time::sleep(Duration::from_millis(250)).await;
            // (It is not there for a moment when it is rotated.)
            if let Ok(new) = log.read() {
                show(new);
            }
        }
    }

    /// Attach to a sandbox console (replay + follow until exit).
    async fn cmd_attach(sandbox_name: &SandboxName) -> anyhow::Result<()> {
        use crate::supervisor::client::AttachConnection;
        use std::io::{Read, Write};

        let client = SupervisorClient::new(sandbox_name);
        if !client.is_running() {
            anyhow::bail!(
                "sandbox '{}' is not running (no control socket at {})",
                sandbox_name,
                client.control_socket_path().display()
            );
        }

        let mut conn = AttachConnection::open(&client).map_err(|e| anyhow::anyhow!("{}", e))?;

        let mut writer = conn.writer_clone().map_err(|e| anyhow::anyhow!("{}", e))?;
        std::thread::spawn(move || {
            let mut stdin = std::io::stdin();
            let mut buf = [0u8; 1024];
            loop {
                match stdin.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => {
                        let data = String::from_utf8_lossy(&buf[..n]).to_string();
                        let frame =
                            serde_json::json!({ "type": "input", "data": data }).to_string();
                        let mut payload = frame.into_bytes();
                        payload.push(b'\n');
                        if writer.write_all(&payload).is_err() {
                            break;
                        }
                    }
                    Err(_) => break,
                }
            }
        });

        while let Some(frame) = conn.next_frame().map_err(|e| anyhow::anyhow!("{}", e))? {
            match frame {
                crate::supervisor::AttachFrame::Output { data } => {
                    print!("{}", data);
                    std::io::stdout().flush().ok();
                }
                crate::supervisor::AttachFrame::Exit { code } => {
                    if code != 0 {
                        eprintln!("\n[console exited with code {}]", code);
                    }
                    return Ok(());
                }
            }
        }
        Ok(())
    }

    async fn cmd_pull(image: &str, format: OutputFormat, verbose: bool) -> anyhow::Result<()> {
        let image = normalize_image(image);
        let pb = create_pull_progress();
        pb.set_message(format!("Pulling {}", image));

        let manager = ImageManager::with_default_cache_and_auth()?;

        if verbose {
            pb.set_message("Connecting to registry...".to_string());
        }

        let pulled = manager.pull(&image).await?;
        if let Some(n) = manager.sign_in_notice() {
            pb.suspend(|| eprintln!("{} {n}", "notice:".yellow()));
        }
        // Disk mode boots an image from its ext4 base disk: build it now, so
        // the first sandbox of the image does not spend its create on it.
        if !runtime::config::image_root_is_folder() {
            pb.set_message(format!("Preparing the disk image of {}", image));
            manager.ext4_base_image(&pulled)?;
        }
        pb.finish_and_clear();

        match format {
            OutputFormat::Text => {
                println!(
                    "{} Pulled {} ({} layers, {})",
                    "✓".green(),
                    image.bold(),
                    pulled.layers.len(),
                    format_bytes(pulled.size)
                );
            }
            OutputFormat::Json => {
                let json = serde_json::json!({
                    "image": image,
                    "layers": pulled.layers.len(),
                    "size": pulled.size,
                    "digest": pulled.config_digest,
                });
                println!("{}", serde_json::to_string_pretty(&json)?);
            }
        }

        Ok(())
    }

    /// List cached images
    fn cmd_volume(action: VolumeAction, format: OutputFormat) -> anyhow::Result<()> {
        use nanosb_cli::{cloud_cli as cloud, volume_cli as volumes};
        let json = matches!(format, OutputFormat::Json);
        let show = |value: serde_json::Value, text: String| -> anyhow::Result<()> {
            match json {
                true => println!("{}", serde_json::to_string_pretty(&value)?),
                false => println!("{text}"),
            }
            Ok(())
        };
        let told = |text: String| show(serde_json::json!({ "message": text }), text.clone());
        match action {
            VolumeAction::Create { name, size } => {
                let made = volumes::create(&name, size)?;
                let text = format!(
                    "Volume '{name}' created. Attach it with: nanosb run --volume '{name}:/PATH' <image>"
                );
                show(serde_json::to_value(made)?, text)
            }
            VolumeAction::Ls => {
                let all = volumes::list()?;
                let states = nanosb_cli::cloud_cli::states(&all)?;
                let rows = all.iter().zip(&states).map(|(v, cloud)| VolumeRow {
                    name: v.name.clone(),
                    kind: volumes::kind(v),
                    size: volumes::usage(v),
                    cloud: cloud.state.clone(),
                });
                let text = match all.is_empty() {
                    true => "No volumes. Make one with: nanosb volume create <name>".to_string(),
                    false => Table::new(rows).to_string(),
                };
                let mut value = serde_json::to_value(&all)?;
                for (v, state) in value.as_array_mut().into_iter().flatten().zip(states) {
                    v["cloud"] = state.state.into();
                }
                show(value, text)
            }
            VolumeAction::Save { name } => {
                let saved = volumes::save(&name)?;
                let mut text = format!("Volume '{name}' saved as {}", saved.id);
                if let Some(notice) = &saved.notice {
                    text.push_str(&format!("\n{notice}"));
                }
                show(serde_json::to_value(&saved)?, text)
            }
            VolumeAction::Versions { name } => {
                let all = volumes::versions(&name)?;
                let rows = all.iter().map(|c| VersionRow {
                    id: c.id.clone(),
                    saved: chrono::DateTime::from_timestamp_millis(c.created_at_ms as i64)
                        .map(|t| format_duration(chrono::Utc::now() - t))
                        .unwrap_or_default(),
                    why: volumes::reason(c),
                });
                let text = match all.is_empty() {
                    true => format!("Volume '{name}' has no saved version yet"),
                    false => Table::new(rows).to_string(),
                };
                show(serde_json::to_value(&all)?, text)
            }
            VolumeAction::Restore { name, version } => {
                let restored = volumes::restore(&name, &version)?;
                let text = format!(
                    "Volume '{name}' is back at {version}. What it held before was saved first (nanosb volume versions '{name}')"
                );
                show(serde_json::to_value(restored)?, text)
            }
            VolumeAction::Copy {
                name,
                new_name,
                size,
            } => {
                let made = volumes::copy(&name, &new_name, size)?;
                show(
                    serde_json::to_value(made)?,
                    format!("Volume '{name}' copied to '{new_name}'"),
                )
            }
            VolumeAction::Grow { name, size } => {
                let grown = volumes::grow(&name, size)?;
                let text = format!("Volume '{name}' is larger now: {}", volumes::usage(&grown));
                show(serde_json::to_value(grown)?, text)
            }
            VolumeAction::Secrets { name } => {
                let found = volumes::secrets(&name)?;
                let text = volumes::secrets_text(&name, &found);
                show(serde_json::to_value(found)?, text)
            }
            VolumeAction::Rm { name } => {
                volumes::remove(&name)?;
                show(
                    serde_json::json!({ "removed": name }),
                    format!("Volume '{name}' removed"),
                )
            }
            VolumeAction::Link {
                name,
                cloud_name,
                yes,
            } => {
                let (question, secrets) = cloud::link_question(&name)?;
                let agreed = yes
                    || match answer_to(&question)? {
                        Some(answer) => answer,
                        None => anyhow::bail!("{question} Nobody could be asked: agree with --yes"),
                    };
                if !agreed {
                    anyhow::bail!("volume '{name}' was not linked");
                }
                if yes && !secrets.paths.is_empty() {
                    eprintln!("{}", volumes::secrets_text(&name, &secrets));
                }
                told(cloud::link(&name, cloud_name.as_deref(), secrets)?)
            }
            VolumeAction::Unlink { name } => told(cloud::unlink(&name)?),
            VolumeAction::Push { name, hand_over } => {
                let bar = transfer_bar();
                let done = cloud::push(&name, hand_over, &mut |bytes| bar.set_position(bytes));
                bar.finish_and_clear();
                told(done?)
            }
            VolumeAction::Pull {
                volume,
                new_name,
                take_over,
            } => {
                let bar = transfer_bar();
                let done = cloud::pull(&volume, new_name.as_deref(), take_over, &mut |bytes| {
                    bar.set_position(bytes)
                });
                bar.finish_and_clear();
                told(done?)
            }
        }
    }

    /// How much was sent or fetched. Shown only on a terminal.
    fn transfer_bar() -> ProgressBar {
        let bar = ProgressBar::new_spinner();
        bar.set_style(
            ProgressStyle::with_template("{spinner} {bytes}")
                .unwrap_or_else(|_| ProgressStyle::default_spinner()),
        );
        bar
    }

    fn cmd_cloud(action: CloudAction, format: OutputFormat) -> anyhow::Result<()> {
        use nanosb_cli::cloud_cli as cloud;
        if let CloudAction::Sharing { switch } = action {
            cloud::set_sharing(switch == Switch::On)?;
        }
        cloud::go_on();
        let status = cloud::status()?;
        match format {
            OutputFormat::Json => println!("{}", serde_json::to_string_pretty(&status)?),
            _ => println!("{}", status.text()),
        }
        Ok(())
    }

    async fn cmd_images(format: OutputFormat) -> anyhow::Result<()> {
        let manager = ImageManager::with_default_cache()?;
        let images = manager.list().await?;

        match format {
            OutputFormat::Text => {
                if images.is_empty() {
                    println!("No images cached. Use 'nanosb pull <image>' to pull an image.");
                    return Ok(());
                }

                let rows: Vec<ImageRow> = images
                    .iter()
                    .map(|img| {
                        let duration = chrono::Utc::now() - img.pulled_at;
                        ImageRow {
                            repository: img.reference.repository.clone(),
                            tag: img.reference.tag.clone(),
                            size: format_bytes(img.size),
                            pulled: format_duration(duration),
                        }
                    })
                    .collect();

                let table = Table::new(rows).to_string();
                println!("{}", table);
            }
            OutputFormat::Json => {
                println!("{}", serde_json::to_string_pretty(&images)?);
            }
        }

        Ok(())
    }

    /// Parse environment variables from --env flags and --env-file(s).
    fn parse_env_vars(
        env_args: &[String],
        env_files: &[String],
    ) -> anyhow::Result<Vec<(String, String)>> {
        let mut vars = Vec::new();

        // Parse --env-file(s) first (later files override earlier ones)
        for path in env_files {
            // Reject symlinks / non-regular / oversized files before reading.
            const MAX_ENV_FILE: u64 = 1 << 20;
            match std::fs::symlink_metadata(path) {
                Ok(m) if m.file_type().is_symlink() => {
                    anyhow::bail!("env file '{}' is a symlink; refusing", path)
                }
                Ok(m) if !m.is_file() => {
                    anyhow::bail!("env file '{}' is not a regular file", path)
                }
                Ok(m) if m.len() > MAX_ENV_FILE => {
                    anyhow::bail!("env file '{}' is too large ({} bytes)", path, m.len())
                }
                Ok(_) => {}
                Err(e) => anyhow::bail!("failed to access env file '{}': {}", path, e),
            }
            let content = std::fs::read_to_string(path).map_err(|e| {
                error!("Failed to read env file '{}': {}", path, e);
                anyhow::anyhow!("Failed to read env file '{}': {}", path, e)
            })?;
            for line in content.lines() {
                let line = line.trim();
                // Skip empty lines and comments
                if line.is_empty() || line.starts_with('#') {
                    continue;
                }
                if let Some((key, value)) = line.split_once('=') {
                    vars.push((key.trim().to_string(), value.trim().to_string()));
                }
            }
        }

        // Parse --env KEY=VALUE flags (override env-file)
        for entry in env_args {
            if let Some((key, value)) = entry.split_once('=') {
                vars.push((key.to_string(), value.to_string()));
            } else {
                // If just KEY is provided, try to read from host environment
                if let Ok(value) = std::env::var(entry) {
                    vars.push((entry.to_string(), value));
                } else {
                    error!("Environment variable '{}' not found", entry);
                    anyhow::bail!(
                        "Environment variable '{}' not found. Use KEY=VALUE format.",
                        entry
                    );
                }
            }
        }

        Ok(vars)
    }

    /// Wait until the sandbox's supervisor reports a terminal state. Returns
    /// `false` if it is still running at the deadline.
    ///
    /// Bounded by [`crate::supervisor::GRACEFUL_STOP_WAIT`]: callers force-stop
    /// (which skips the dockerd drain), but a graceful stop already in flight
    /// keeps draining and can hold the sandbox up to that bound.
    async fn wait_supervisor_stopped(client: &crate::supervisor::client::SupervisorClient) -> bool {
        // And as long as a save of its work moves on (Windows).
        let mut wait = nanosb_host::supervisor::save_progress::StopWait::new(
            crate::supervisor::GRACEFUL_STOP_WAIT,
        );
        loop {
            match client.read_state() {
                None => return true,
                Some(state)
                    if matches!(
                        state.state,
                        crate::supervisor::SandboxState::Stopped
                            | crate::supervisor::SandboxState::Error
                    ) =>
                {
                    return true;
                }
                _ => {}
            }
            if wait.over(client.sandbox_dir()) {
                return false;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
    }

    fn supervisor_sandbox_dirs() -> Vec<std::path::PathBuf> {
        let base = crate::supervisor::sandboxes_root();
        let mut out = Vec::new();
        if let Ok(entries) = std::fs::read_dir(&base) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_dir() {
                    out.push(path);
                }
            }
        }
        out
    }

    fn spawn_supervisor(
        sandbox_name: &str,
        config_json: &str,
        extra_mounts_json: &str,
        boot_env_json: &str,
        origin_json: &str,
        timeout_secs: u32,
        starting: &nanosb_host::starting::StartClaim,
    ) -> anyhow::Result<nanosb_cli::deploy::Spawned> {
        nanosb_cli::deploy::spawn_supervisor(
            sandbox_name,
            config_json,
            extra_mounts_json,
            boot_env_json,
            origin_json,
            timeout_secs,
            starting,
        )
    }

    async fn wait_supervisor_running(
        client: &crate::supervisor::client::SupervisorClient,
        spawned: &nanosb_cli::deploy::Spawned,
        timeout_secs: u64,
    ) -> anyhow::Result<()> {
        nanosb_cli::deploy::wait_supervisor_running(client, spawned, timeout_secs).await
    }

    #[allow(clippy::too_many_arguments)]
    async fn cmd_apply(
        file: &str,
        prune: bool,
        force: bool,
        dry_run: bool,
        only: Option<&SandboxName>,
        yes: bool,
        format: OutputFormat,
        verbose: bool,
    ) -> anyhow::Result<()> {
        use crate::supervisor::client::SupervisorClient;
        use std::path::PathBuf;

        let path = PathBuf::from(file);
        let path = if path.is_dir() {
            sandbox::find_sandbox_file(&path)
                .ok_or_else(|| anyhow::anyhow!("no sandbox.yml found in {}", path.display()))?
        } else {
            path
        };
        if !path.exists() {
            anyhow::bail!("manifest not found: {}", path.display());
        }
        // Saved with the sandbox: it must name this file from any folder.
        let path = sandbox::whole_config_file(&path).map_err(anyhow::Error::msg)?;

        let configs = sandbox::load_sandbox_files(std::slice::from_ref(&path))
            .map_err(|e| anyhow::anyhow!("{}", e))?;

        // Resolve agent definitions + skills from the registry so apply materializes
        // skill files (the TUI does the same). Fatal on unknown skill when a registry
        // is present; non-fatal when no registry is found.
        // Builds without the TUI (Windows for now, WIN-48) have no agent
        // registry: the sandbox files apply as written.
        #[cfg(feature = "tui")]
        let configs = {
            let registry = nanosb_cli::tui::run::load_agents_registry();
            nanosb_cli::tui::run::resolve_agent_configs(registry.as_ref(), configs)?
        };

        let mut results: Vec<(String, String, String)> = Vec::new();
        let mut any_error = false;

        for (_key, config) in &configs {
            let name = config.sandbox.name.clone();
            if let Some(only) = only {
                if name != **only {
                    continue;
                }
            }

            // Plan + apply are shared with the desktop app's import
            // (`nanosb_host::apply`).
            let sandbox_dir = SupervisorClient::new(&name).sandbox_dir().to_path_buf();
            let planned = nanosb_host::apply::plan_apply(config, &sandbox_dir, force)?;
            let action = planned.action.as_str();
            let image = planned.rc.image.clone();

            if verbose {
                eprintln!("apply: {} -> {}", name, action);
            }

            // A script with the same file in another folder: nobody said that the files
            // of the sandbox may go.
            if let Some(why) = planned.left_alone().filter(|_| !yes && !can_ask()) {
                eprintln!("{} {name}: {why}", "notice:".yellow());
                let why = "it works in another folder".to_string();
                results.push((name, "kept".to_string(), why));
                continue;
            }

            let notice = match dry_run {
                true => planned.said(),
                false => planned.notice.clone(),
            };
            if let Some(n) = notice {
                eprintln!("{} {name}: {n}", "notice:".yellow());
            }

            if dry_run {
                let action = if planned.refused { "refused" } else { action };
                results.push((name, action.to_string(), "dry-run".to_string()));
                continue;
            }

            if let Some(ends) = &planned.ends {
                if !may_end(&name, ends, "Make it again now?", yes)? {
                    let why = "its files would end with its run".to_string();
                    results.push((name, "kept".to_string(), why));
                    continue;
                }
            }

            let manifest = path.to_string_lossy().to_string();
            let outcome = tokio::task::spawn_blocking(move || {
                nanosb_host::apply::apply_planned(
                    &planned,
                    &manifest,
                    &nanosb_host::apply::SupervisorBackend {
                        flush: Some(nanosb_cli::host_volumes::flush_users),
                        ..Default::default()
                    },
                    false,
                )
                .map_err(|f| f.error)
            })
            .await
            .map_err(|e| anyhow::anyhow!("apply task failed: {}", e))
            .and_then(|r| r);

            match outcome {
                Ok(_) => results.push((name, action.to_string(), image)),
                Err(e) => {
                    any_error = true;
                    results.push((name, "error".to_string(), e.to_string()));
                }
            }
        }

        if prune {
            // The same sandbox can have other letter case there: the file system
            // says whether it is the same folder.
            use nanosb_platform::fs::path_file_id;
            let is_declared = |name: &str, dir: &std::path::Path| {
                configs.iter().map(|(_, c)| &c.sandbox.name).any(|n| {
                    let there = path_file_id(&nanosb_host::supervisor::sandbox_dir(n));
                    *n == name
                        || match (there, path_file_id(dir)) {
                            (Ok(there), Ok(id)) => there == id,
                            (Err(e), _) if e.kind() == std::io::ErrorKind::NotFound => false,
                            // It can't say: rather kept than deleted.
                            _ => n.eq_ignore_ascii_case(name),
                        }
                })
            };
            for dir in supervisor_sandbox_dirs() {
                let Some(name) = dir.file_name().map(|n| n.to_string_lossy().to_string()) else {
                    continue;
                };
                if is_declared(&name, &dir) || !dir.join("config.json").exists() {
                    continue;
                }
                let client = SupervisorClient::new(&name);
                if dry_run {
                    let kept = nanosb_host::deploy::kept_work(&dir).is_some();
                    let ends = nanosb_host::agent::ends_with_run(&dir).filter(|_| !kept);
                    if let Some(ends) = ends {
                        eprintln!("{} {name}: {ends}", "notice:".yellow());
                    }
                    let action = if kept { "kept" } else { "deleted" };
                    results.push((name, action.to_string(), "dry-run".to_string()));
                    continue;
                }
                // Before it is stopped: it stays anyway. (One that is being started
                // is refused below, with that.)
                let refused = match nanosb_host::starting::preparing(&dir) {
                    true => Ok(()),
                    false => nanosb_host::deploy::refuse_removal(&dir),
                };
                if let Err(why) = refused {
                    any_error = true;
                    results.push((name, "error".to_string(), why));
                    continue;
                }
                if client.is_running() {
                    if nanosb_host::agent::ends_with_run(&dir).is_some() {
                        let ended = nanosb_host::agent::ended_with_run(&name);
                        eprintln!("{} {ended}", "notice:".yellow());
                    }
                    let _ = client.stop(true);
                    if !wait_supervisor_stopped(&client).await {
                        any_error = true;
                        results.push((
                            name,
                            "error".to_string(),
                            format!(
                                "still running after {}s; not deleting it",
                                crate::supervisor::GRACEFUL_STOP_WAIT.as_secs()
                            ),
                        ));
                        continue;
                    }
                }
                // Never under the VM of a supervisor that was killed.
                let removed = nanosb_host::supervisor::vm::end_orphan(&dir)
                    .map_err(std::io::Error::other)
                    .and_then(|_| {
                        nanosb_host::starting::hold(&dir, nanosb_host::starting::REMOVE_WAIT)
                    })
                    .and_then(|held| held.remove(&crate::supervisor::sandboxes_root()));
                match removed {
                    Ok(()) => results.push((name, "deleted".to_string(), String::new())),
                    Err(e) => {
                        any_error = true;
                        results.push((name, "error".to_string(), e.to_string()));
                    }
                }
            }
        }

        match format {
            OutputFormat::Text => {
                for (name, action, detail) in &results {
                    println!("{:<10} {:<24} {}", action, name, detail);
                }
            }
            OutputFormat::Json => {
                let json: Vec<_> = results
                    .iter()
                    .map(|(name, action, detail)| {
                        serde_json::json!({ "name": name, "action": action, "detail": detail })
                    })
                    .collect();
                println!("{}", serde_json::to_string_pretty(&json)?);
            }
        }

        if any_error {
            anyhow::bail!("one or more sandboxes failed to apply");
        }
        Ok(())
    }

    /// Whether somebody can be asked: there is a terminal.
    fn can_ask() -> bool {
        use std::io::IsTerminal;
        std::io::stdin().is_terminal() && std::io::stderr().is_terminal()
    }

    /// The user's answer to a question with only yes and no, in a terminal. `None`:
    /// there is none, so nobody could answer.
    fn answer_to(question: &str) -> std::io::Result<Option<bool>> {
        if !can_ask() {
            return Ok(None);
        }
        // (A script in a terminal, as with `ssh -t`, waits here for ever.)
        eprint!("{question} (--yes: without this question) [y/N] ");
        let mut answer = String::new();
        std::io::stdin().read_line(&mut answer)?;
        let answer = answer.trim().to_lowercase();
        Ok(Some(["y", "yes"].contains(&answer.as_str())))
    }

    /// Whether to end the run of the sandbox `name`, with which files of it end: `ends`
    /// says which, and how to copy them while it runs. In a terminal the user is asked,
    /// but for `yes`; a script goes on, and is told that they are gone.
    fn may_end(name: &str, ends: &str, question: &str, yes: bool) -> std::io::Result<bool> {
        let notice = "notice:".yellow();
        let answer = match yes {
            true => None,
            false => answer_to(&format!("{notice} {ends}\n{question}"))?,
        };
        if answer.is_none() {
            eprintln!("{notice} {}", nanosb_host::agent::ended_with_run(name));
        }
        Ok(answer.unwrap_or(true))
    }

    /// What the sandbox's boot wants the user to know, on stderr.
    fn print_boot_notices(client: &crate::supervisor::client::SupervisorClient) {
        print_boot_notices_but(client, |_| false);
    }

    /// [`print_boot_notices`] without those that were `said` already.
    fn print_boot_notices_but(
        client: &crate::supervisor::client::SupervisorClient,
        said: impl Fn(&str) -> bool,
    ) {
        for n in client.boot_notices().iter().filter(|n| !said(n)) {
            eprintln!("{} {n}", "notice:".yellow());
        }
    }

    /// `nanosb restart --from`: save the whole paths of `sandbox_id` for the relative
    /// ones that an earlier version saved, which start at `folder`.
    fn save_paths_from(
        sandbox_id: &SandboxName,
        folder: &std::path::Path,
        yes: bool,
    ) -> anyhow::Result<()> {
        let dir = nanosb_host::supervisor::sandbox_dir(sandbox_id);
        if !dir.exists() {
            anyhow::bail!("sandbox not found: {}", sandbox_id);
        }
        anyhow::ensure!(folder.is_dir(), "{} is no folder", folder.display());
        // Refused while it runs: its supervisor has the paths it needs.
        let claim = nanosb_host::starting::claim(&dir)?;
        let whole = nanosb_host::agent::whole_paths(&dir, folder).map_err(anyhow::Error::msg)?;
        let Some(whole) = whole else {
            eprintln!("note: '{sandbox_id}' has no relative paths; --from changes nothing");
            return Ok(());
        };
        for (saved, path) in &whole.paths {
            println!("{saved} is {}", path.display());
        }
        // `.` is in every folder: that alone doesn't show that this is the one.
        if !whole.manifest.is_file() && !yes {
            let warning = format!(
                "'{sandbox_id}' was applied from {}, which is not there: this may be the wrong folder",
                whole.manifest.display()
            );
            let question = format!("{} {warning}. Take it?", "warning:".yellow());
            match answer_to(&question)? {
                None => anyhow::bail!("{warning}. Nothing was changed; --yes takes it anyway"),
                Some(false) => anyhow::bail!("nothing was changed"),
                Some(true) => {}
            }
        }
        whole.save(&claim).map_err(anyhow::Error::msg)
    }

    #[allow(clippy::too_many_arguments)]
    async fn cmd_restart(
        sandbox_id: &SandboxName,
        env_args: &[String],
        env_file: Option<&str>,
        allow_no_env: bool,
        new_disk: bool,
        discard_unsaved: bool,
        from: Option<(&std::path::Path, bool)>,
        verbose: bool,
    ) -> anyhow::Result<()> {
        if verbose {
            eprintln!("Restarting sandbox '{}'", sandbox_id);
        }
        let env_files: Vec<String> = env_file.iter().map(|s| s.to_string()).collect();
        let env_files = whole_paths(&env_files);
        let given = parse_env_vars(env_args, &env_files)?;
        let given: std::collections::HashMap<String, String> = given.into_iter().collect();
        let env = nanosb_cli::deploy::StartEnv {
            given: Some(&given).filter(|g| !g.is_empty()),
            allow_missing: allow_no_env,
            users_shell: true,
            flags: Some((env_args, &env_files)),
        };
        if let Some((folder, yes)) = from {
            save_paths_from(sandbox_id, folder, yes)?;
        }
        // Refused before anything is stopped.
        nanosb_host::agent::check_restart(&nanosb_host::supervisor::sandbox_dir(sandbox_id))
            .map_err(|why| anyhow::anyhow!(why))?;
        let dir = nanosb_host::supervisor::sandbox_dir(sandbox_id);
        if new_disk {
            let sound = || {
                let old = nanosb_host::supervisor::disk_swap::untold_at(&dir);
                let old = old.map(|at| {
                    format!(
                        ". It has a new one already: its old one is kept at {}",
                        at.display()
                    )
                });
                anyhow::anyhow!(
                    "the disk of '{sandbox_id}' is not damaged (its last start did not fail on it), so it was kept; restart it without --new-disk{}",
                    old.unwrap_or_default()
                )
            };
            if !nanosb_host::supervisor::disk_swap::replaceable(&dir) {
                return Err(sound());
            }
            // Held until it runs on the new disk, or has its old one back. That
            // somebody else starts it is said before the disk is asked about.
            let claim = nanosb_host::starting::claim(&dir)?;
            if let Some(why) = nanosb_host::deploy::kept_work(&dir).filter(|_| !discard_unsaved) {
                anyhow::bail!(
                    "the disk of '{sandbox_id}' was kept: {why} (`nanosb restart --new-disk --discard-unsaved {}`)",
                    nanosb_platform::shell::word_or(&sandbox_id.to_string(), "name")
                );
            }
            nanosb_cli::deploy::check_env(&dir, sandbox_id, env).map_err(say_how)?;
            let swap =
                nanosb_host::supervisor::disk_swap::set_aside_asked(&claim)?.ok_or_else(sound)?;
            match swap.kept_at() {
                // (That a sound one stays is said once the sandbox runs.)
                Some(kept) => println!(
                    "Starting {sandbox_id} on a new disk. The old one is kept at {}{}.",
                    kept.display(),
                    if swap.is_damaged() {
                        " until it runs"
                    } else {
                        ""
                    }
                ),
                None => println!("Starting {sandbox_id} on a new disk. The old one was gone."),
            }
            // Not through the helper: the claim is this process's.
            let started = nanosb_cli::deploy::restart_claimed(
                sandbox_id,
                env,
                nanosb_cli::deploy::SUPERVISOR_START_TIMEOUT_SECS,
                Some(&claim),
            )
            .and_then(|()| runs_on(&crate::supervisor::client::SupervisorClient::at(dir)));
            return match started {
                Ok(()) => {
                    let why = swap.why();
                    let kept = swap.done();
                    println!(
                        "{} Restarted {} on a new disk",
                        "✓".green(),
                        sandbox_id.bold()
                    );
                    if let Some(kept) = &kept {
                        println!(
                            "Its old disk is sound, but {why}. It stays at {}, with the installed packages and other files that are only there. Delete it once you don't need them.",
                            kept.display()
                        );
                    }
                    // (Its own notice of that disk says the same.)
                    let kept = kept.map(|at| at.display().to_string());
                    let client = crate::supervisor::client::SupervisorClient::new(sandbox_id);
                    print_boot_notices_but(&client, |n| {
                        kept.as_ref().is_some_and(|at| n.contains(at))
                    });
                    Ok(())
                }
                Err(e) if swap.kept_at().is_none() => Err(e),
                Err(e) => match swap.undo() {
                    Ok(()) => Err(e.context("it did not start, so its old disk was put back")),
                    Err(kept) => Err(e.context(kept)),
                },
            };
        }
        restart_now(sandbox_id, env).map_err(say_how)?;
        println!("{} Restarted {}", "✓".green(), sandbox_id.bold());
        print_boot_notices(&crate::supervisor::client::SupervisorClient::new(
            sandbox_id,
        ));
        Ok(())
    }

    /// Whether a sandbox that was just started goes on: its guest agent
    /// answered, its workload ran, or it still runs after a moment (one
    /// without an exec channel is `running` before its guest booted).
    fn runs_on(client: &crate::supervisor::client::SupervisorClient) -> anyhow::Result<()> {
        let until = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            let state = client
                .read_state()
                .ok_or_else(|| anyhow::anyhow!("it left no state"))?;
            if state.exec_ready || state.workload_ended {
                return Ok(());
            }
            if !state.state.is_active() {
                anyhow::bail!("{}", state.start_failure_message());
            }
            if std::time::Instant::now() >= until {
                return Ok(());
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
    }

    /// What to do about an environment that can't be found.
    fn say_how(e: anyhow::Error) -> anyhow::Error {
        use nanosb_cli::deploy::EnvMissing;
        let Some(EnvMissing(name, _)) = e.downcast_ref::<EnvMissing>() else {
            return e;
        };
        let name = nanosb_platform::shell::word_or(name, "name");
        anyhow::anyhow!(
            "{e}.\n  With values:    nanosb restart -e KEY=VALUE {name}   (-e KEY: this shell's value; --env-file FILE)\n  Without them:   nanosb restart --allow-no-env {name}"
        )
    }

    /// Restart one that runs in place, which keeps its environment; else, and when
    /// that request can't be delivered, by a new supervisor. That one is started
    /// here, not by the helper: this shell's variables are the user's.
    fn restart_now(sandbox_id: &str, env: nanosb_cli::deploy::StartEnv<'_>) -> anyhow::Result<()> {
        use crate::supervisor::client::{Life, SupervisorClient};
        if SupervisorClient::new(sandbox_id).life() == Life::Up {
            if env.given.is_some() {
                anyhow::bail!(
                    "'{sandbox_id}' is running with the environment it was started with; `nanosb stop {}` first",
                    nanosb_platform::shell::word_or(sandbox_id, "name")
                );
            }
            // Its own supervisor does it, whether a helper runs or not.
            let in_place = nanosb_client::SandboxClient::for_sandbox(sandbox_id)
                .and_then(|client| client.sandbox(sandbox_id).restart());
            let Err(e) = in_place else {
                let dir = nanosb_host::supervisor::sandbox_dir(sandbox_id);
                let lacks = nanosb_host::agent::older_run_lacks(&dir);
                if let Some(note) = nanosb_host::agent::older_run_note(&dir, &lacks) {
                    eprintln!("note: {note}");
                }
                return Ok(());
            };
            // Respawning while a delivered in-place restart is still running
            // would race it, so fall back only when the request never landed.
            if !nanosb_cli::deploy::restart_should_respawn(&e) {
                anyhow::bail!("restart of '{}' failed: {e}", sandbox_id);
            }
            eprintln!(
                "note: restarting '{}' via supervisor respawn (state reset): {e}",
                sandbox_id
            );
        }
        nanosb_cli::deploy::restart_sandbox(
            sandbox_id,
            env,
            nanosb_cli::deploy::SUPERVISOR_START_TIMEOUT_SECS,
        )
    }

    async fn cmd_describe(sandbox_id: &SandboxName) -> anyhow::Result<()> {
        use crate::supervisor::client::SupervisorClient;

        let client = SupervisorClient::new(sandbox_id);
        let dir = client.sandbox_dir().to_path_buf();
        if !dir.exists() {
            anyhow::bail!("sandbox not found: {}", sandbox_id);
        }

        println!("Name:      {}", sandbox_id);
        if let Some(state) = client.settled_state() {
            println!("State:     {:?}", state.state);
            println!("PID:       {:?}", state.pid);
            println!("Exit code: {:?}", state.exit_code);
            if state.gone_without_a_word() {
                println!(
                    "Ended:     {}",
                    nanosb_host::supervisor::client::ENDED_UNSEEN
                );
            }
            println!("Started:   {}", state.started_at);
            println!("Config:    {}", state.config_hash);
            for n in &state.notices {
                println!("Notice:    {n}");
            }
            if let Some(docker) = nanosb_cli::supervisor::proto::docker_status_for(&dir, &state) {
                println!(
                    "docker: {}",
                    nanosb_cli::deploy::format_docker_status(&docker)
                );
            }
        }

        if let Ok(raw) = std::fs::read_to_string(dir.join("config.json")) {
            if let Ok(rc) = serde_json::from_str::<runtime::config::SandboxConfig>(&raw) {
                println!("Image:     {}", rc.image);
                println!("CPUs:      {}", rc.cpus);
                println!("Memory:    {} MB", rc.memory_mb);
                println!("Mode:      {:?}", rc.runtime_mode);
                if let Some(cmd) = &rc.command {
                    println!("Command:   {} {}", cmd, rc.command_args.join(" "));
                }
                // The sandbox's own mounts (sandbox.yml `mounts`, `run` mounts).
                for m in &rc.mounts {
                    println!(
                        "Mount:     {} -> {} (ro={})",
                        m.host_path.display(),
                        m.container_path,
                        m.readonly
                    );
                }
            }
        }

        if let Ok(raw) = std::fs::read_to_string(dir.join("deploy.json")) {
            if let Ok(deploy) = serde_json::from_str::<serde_json::Value>(&raw) {
                if let Some(mounts_json) = deploy["extra_mounts_json"].as_str() {
                    if let Ok(mounts) =
                        serde_json::from_str::<Vec<runtime::config::ExtraMount>>(mounts_json)
                    {
                        for mount in mounts {
                            println!(
                                "Mount:     {} -> {} (ro={})",
                                mount.host_path, mount.target, mount.readonly
                            );
                        }
                    }
                }
            }
        }

        let console_log = dir.join("logs").join("console.log");
        if console_log.exists() {
            println!("Logs:      {}", console_log.display());
        }
        Ok(())
    }

    /// `files` as they are named from any folder.
    fn whole_paths(files: &[String]) -> Vec<String> {
        let whole = |f: &String| match std::path::absolute(f) {
            Ok(path) => path.to_string_lossy().into_owned(),
            Err(_) => f.clone(),
        };
        files.iter().map(whole).collect()
    }

    #[allow(clippy::too_many_arguments)]
    async fn cmd_run_next(
        sandbox_name: &SandboxName,
        image: &str,
        cpus: u32,
        memory: u32,
        env_vars: &[(String, String)],
        env_args: &[String],
        env_files: &[String],
        ports: &[(u16, u16)],
        volumes: &[nanosb_protocol::MountSpec],
        timeout: u32,
        disk: u64,
        max_pids: u32,
        user: Option<&str>,
        home: Option<&str>,
        workdir: Option<&str>,
        exec: bool,
        follow: bool,
        detach: bool,
        command: &[String],
        format: OutputFormat,
        verbose: bool,
    ) -> anyhow::Result<()> {
        use crate::supervisor::client::SupervisorClient;

        let sandbox_name: &str = sandbox_name;
        // Before anything of the sandbox is touched, and until it runs.
        let starting =
            nanosb_host::starting::claim(SupervisorClient::new(sandbox_name).sandbox_dir())?;
        nanosb_host::agent::refuse_unsaved_disk(starting.dir())?;
        let image = normalize_image(image);
        let mut builder = runtime::config::SandboxConfig::builder()
            .name(sandbox_name)
            .image(&image)
            .cpus(cpus)
            .memory_mb(memory)
            .timeout_secs(timeout)
            .disk_quota_mb(disk)
            .max_pids(max_pids)
            .runtime_mode(runtime::config::RuntimeMode::Next);
        if let Some(u) = user {
            builder = builder.user(u);
        }
        if let Some(h) = home {
            builder = builder.home(h);
        }
        if let Some(w) = workdir {
            builder = builder.workdir(w);
        }
        for (key, value) in env_vars {
            builder = builder.env(key, value);
        }
        let mut config = builder.build();
        for (host, guest) in ports {
            config
                .network
                .port_mappings
                .push(runtime::config::PortMapping::tcp(*host, *guest));
        }
        if !command.is_empty() {
            config.command = Some(command[0].clone());
            config.command_args = command[1..].to_vec();
        }

        if !volumes.is_empty() {
            for volume in volumes {
                config
                    .mounts
                    .push(nanosb_host::spec::mount_spec_to_mount(volume)?);
            }
            nanosb_host::home_volume::part_homes(&mut config);
            let client = SupervisorClient::new(sandbox_name);
            nanosb_cli::deploy::prepare_shared_volumes(&mut config, client.sandbox_dir())?;
        }

        // Optional exec channel: stage the guest agent and bridge a host vsock
        // socket so `nanosb exec` can run commands in this sandbox.
        let mut extra_mounts: Vec<runtime::config::ExtraMount> = Vec::new();
        // On a folder root the agent also mounts the volumes.
        let mounts_volumes = !volumes.is_empty() && runtime::config::image_root_is_folder();
        if exec || mounts_volumes {
            let sandbox_dir = SupervisorClient::new(sandbox_name)
                .sandbox_dir()
                .to_path_buf();
            let agent_dir = sandbox_dir.join("agent");
            let guest_path = nanosb_cli::deploy::stage_exec_agent(&agent_dir)?;
            extra_mounts.push(runtime::config::ExtraMount {
                tag: "agent".to_string(),
                host_path: agent_dir.to_string_lossy().to_string(),
                target: "/agent".to_string(),
                readonly: false,
                give: false,
            });
            if exec {
                let exec_sock = sandbox_dir.join("exec.sock");
                let _ = std::fs::remove_file(&exec_sock);
                config.vsock_socket = Some(exec_sock.to_string_lossy().to_string());
                config.vsock_port = Some(nanosb_cli::deploy::EXEC_VSOCK_PORT);
                // With no user command, PID 1 is the agent itself; otherwise the
                // workload stays PID 1 and the agent runs resident alongside it.
                if command.is_empty() {
                    config.command = Some(guest_path);
                    config.command_args = vec![nanosb_cli::deploy::EXEC_VSOCK_PORT.to_string()];
                } else {
                    config.exec_agent = Some(guest_path);
                }
            }
        }
        let extra_mounts_json = serde_json::to_string(&extra_mounts)?;

        let config_json = serde_json::to_string(&config)?;
        let (config_json, boot_env_json) = nanosb_cli::deploy::extract_boot_env(&config_json)?;

        let origin = nanosb_cli::deploy::Origin::cli(
            env_vars.iter().map(|(k, _)| k.clone()).collect(),
            whole_paths(env_files),
        )
        .with_flags(env_args);

        let json_mode = matches!(format, OutputFormat::Json);
        if json_mode && follow {
            eprintln!("warning: --follow is ignored in json mode (output captured in \"output\")");
        }
        let spawned = spawn_supervisor(
            sandbox_name,
            &config_json,
            &extra_mounts_json,
            &boot_env_json,
            &origin.to_json(),
            timeout,
            &starting,
        )?;
        let client = SupervisorClient::new(sandbox_name);
        let started = wait_supervisor_running(
            &client,
            &spawned,
            nanosb_cli::deploy::SUPERVISOR_START_TIMEOUT_SECS,
        )
        .await;
        drop(starting);
        if let Err(e) = started {
            // A program that is not there has the same exit code whether that was
            // found while its start was waited for or a moment later.
            // (Only as this run's state says it: an earlier one's may still be there.)
            let state = spawned.state(&client).ok().flatten();
            match state.and_then(|s| failed_run_code(&s)) {
                Some(code) if json_mode => {
                    let said = std::fs::read(client.console_log_path()).unwrap_or_default();
                    let said = String::from_utf8_lossy(&said);
                    print_run(sandbox_name, &image, code, &said, Some(&e.to_string()))?;
                    std::process::exit(code);
                }
                Some(code) => {
                    eprintln!("Error: {e}");
                    std::process::exit(code);
                }
                _ => return Err(e),
            }
        }
        print_boot_notices(&client);
        if detach {
            if json_mode {
                let json = serde_json::json!({ "sandbox": sandbox_name, "image": image });
                println!("{}", serde_json::to_string_pretty(&json)?);
            } else {
                println!("{}", sandbox_name);
            }
            return Ok(());
        }
        if !json_mode {
            println!("{} Sandbox {} started", "✓".green(), sandbox_name.bold());
        }

        let mut log = nanosb_host::supervisor::log_tail::LogTail::new(client.console_log_path());
        let mut captured = String::new();
        // Why it never ran, or that nobody saw its end.
        let (exit_code, failed) = loop {
            // The state first: what its end leaves in the log is read then.
            let ended = client.settled_state().filter(|s| !s.state.is_active());
            let new = log.read().unwrap_or_default();
            if follow && !json_mode {
                use std::io::Write;
                print!("{new}");
                std::io::stdout().flush().ok();
            } else {
                captured.push_str(&new);
            }
            if let Some(state) = ended {
                let why = match state.gone_without_a_word() {
                    true => Some(nanosb_host::supervisor::client::ENDED_UNSEEN.to_string()),
                    false => (state.failure.as_ref()).map(|_| state.start_failure_message()),
                };
                break (state.exit_code.unwrap_or(255), why);
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        };

        if json_mode {
            print_run(
                sandbox_name,
                &image,
                exit_code,
                &captured,
                failed.as_deref(),
            )?;
        } else if let Some(why) = failed {
            eprintln!("Error: {why}");
        }
        if verbose {
            eprintln!("sandbox '{}' finished", sandbox_name);
        }
        if exit_code != 0 {
            std::process::exit(exit_code);
        }
        Ok(())
    }

    /// What `nanosb run --format json` prints at the end. `failed`: why it never ran, or
    /// that nobody saw its end.
    fn print_run(
        sandbox: &str,
        image: &str,
        exit_code: i32,
        output: &str,
        failed: Option<&str>,
    ) -> anyhow::Result<()> {
        let mut json = serde_json::json!({
            "sandbox": sandbox,
            "image": image,
            "exit_code": exit_code,
            "output": output,
        });
        if let Some(why) = failed {
            json["error"] = why.into();
        }
        println!("{}", serde_json::to_string_pretty(&json)?);
        Ok(())
    }

    /// The exit code of `nanosb run` for a sandbox whose VM ended before its program
    /// ran. `None`: `state` is of no such start.
    pub(super) fn failed_run_code(state: &crate::supervisor::SupervisorState) -> Option<i32> {
        let in_guest = state.failure.as_ref()?.phase == nanosb_host::supervisor::boot::GUEST;
        state.exit_code.filter(|c| in_guest && (1..256).contains(c))
    }

    /// Parse `--port` specs into (host, guest) pairs. Format: "HOST:GUEST" or "PORT" (same).
    fn parse_port_specs(specs: &[String]) -> anyhow::Result<Vec<(u16, u16)>> {
        let mut out = Vec::with_capacity(specs.len());
        for s in specs {
            let s = s.trim();
            if s.is_empty() {
                continue;
            }
            let pair = if let Some((h, g)) = s.split_once(':') {
                let host: u16 = h
                    .parse()
                    .map_err(|_| anyhow::anyhow!("invalid host port in '{}'", s))?;
                let guest: u16 = g
                    .parse()
                    .map_err(|_| anyhow::anyhow!("invalid guest port in '{}'", s))?;
                (host, guest)
            } else {
                let p: u16 = s
                    .parse()
                    .map_err(|_| anyhow::anyhow!("invalid port '{}'", s))?;
                (p, p)
            };
            out.push(pair);
        }
        Ok(out)
    }

    #[allow(clippy::too_many_arguments)]
    async fn cmd_run(
        image: &str,
        name: Option<SandboxName>,
        cpus: u32,
        memory: u32,
        env_args: &[String],
        env_file: Option<&str>,
        ports: &[(u16, u16)],
        volumes: &[nanosb_protocol::MountSpec],
        timeout: u32,
        disk: u64,
        max_pids: u32,
        user: Option<&str>,
        home: Option<&str>,
        workdir: Option<&str>,
        exec: bool,
        follow: bool,
        detach: bool,
        command: &[String],
        format: OutputFormat,
        verbose: bool,
    ) -> anyhow::Result<()> {
        let sandbox_name = name.unwrap_or_else(|| {
            SandboxName(format!(
                "sandbox-{}",
                &uuid::Uuid::new_v4().to_string()[..8]
            ))
        });

        let env_files: Vec<String> = env_file.iter().map(|s| s.to_string()).collect();
        let env_vars = parse_env_vars(env_args, &env_files)?;

        cmd_run_next(
            &sandbox_name,
            image,
            cpus,
            memory,
            &env_vars,
            env_args,
            &env_files,
            ports,
            volumes,
            timeout,
            disk,
            max_pids,
            user,
            home,
            workdir,
            exec,
            follow,
            detach,
            command,
            format,
            verbose,
        )
        .await
    }

    /// Execute a command in a running sandbox over its exec channel.
    async fn cmd_exec(
        sandbox: &SandboxName,
        shell: bool,
        tty: bool,
        follow: bool,
        command: &[String],
    ) -> anyhow::Result<()> {
        use crate::supervisor::client::SupervisorClient;

        if command.is_empty() {
            anyhow::bail!("no command specified. Usage: nanosb exec <sandbox> <command>");
        }

        let client = SupervisorClient::new(sandbox);
        if !client.is_running() {
            anyhow::bail!("sandbox '{}' is not running", sandbox);
        }

        let sock = client.sandbox_dir().join("exec.sock");
        if !sock.exists() {
            anyhow::bail!(
                "sandbox '{}' has no exec channel (start it with --exec)",
                sandbox
            );
        }
        let exec = runtime::exec::ExecClient::new(sock);

        let opts = runtime::exec::ExecOptions::new().shell(shell).tty(tty);
        let (program, args): (String, Vec<String>) = if shell {
            (command.join(" "), Vec::new())
        } else {
            (command[0].clone(), command[1..].to_vec())
        };
        let arg_refs: Vec<&str> = args.iter().map(String::as_str).collect();

        // A PTY implies streaming (interactive).
        if follow || tty {
            use std::io::Write;
            let mut handle = exec
                .start(&program, &arg_refs, opts)
                .map_err(|e| anyhow::anyhow!("{}", e))?;

            // For a PTY, forward the host's stdin to the guest while reading
            // guest output. The handle is not shared, so multiplex manually:
            // poll stdin briefly, then drain any available guest events.
            if tty {
                #[cfg(unix)]
                let mut stdin_buf = [0u8; 1024];
                #[cfg(unix)]
                let mut keyfds = [libc::pollfd {
                    fd: 0,
                    events: libc::POLLIN,
                    revents: 0,
                }];
                // Windows has no poll(2) on stdin: a thread reads it into a
                // channel, drained with the same 50 ms budget.
                #[cfg(not(unix))]
                let stdin_rx = {
                    let (tx, rx) = std::sync::mpsc::channel::<Vec<u8>>();
                    std::thread::spawn(move || {
                        use std::io::Read;
                        let mut buf = [0u8; 1024];
                        let mut stdin = std::io::stdin();
                        while let Ok(n) = stdin.read(&mut buf) {
                            if n == 0 || tx.send(buf[..n].to_vec()).is_err() {
                                break;
                            }
                        }
                    });
                    rx
                };
                loop {
                    #[cfg(unix)]
                    {
                        let r = unsafe { libc::poll(keyfds.as_mut_ptr(), 1, 50) };
                        if r > 0 && keyfds[0].revents & libc::POLLIN != 0 {
                            let n = unsafe {
                                libc::read(
                                    0,
                                    stdin_buf.as_mut_ptr() as *mut libc::c_void,
                                    stdin_buf.len(),
                                )
                            };
                            if n > 0 {
                                let s =
                                    String::from_utf8_lossy(&stdin_buf[..n as usize]).to_string();
                                let _ = handle.write_stdin(&s);
                            }
                        }
                    }
                    #[cfg(not(unix))]
                    if let Ok(chunk) = stdin_rx.recv_timeout(std::time::Duration::from_millis(50)) {
                        let _ = handle.write_stdin(&String::from_utf8_lossy(&chunk));
                    }
                    // Drain whatever the guest has produced so far.
                    match handle.next_event(Some(std::time::Duration::from_millis(10))) {
                        Ok(Some(runtime::exec::ExecEvent::Output(c))) => {
                            let out = std::io::stdout();
                            let mut h = out.lock();
                            let _ = h.write_all(c.data.as_bytes());
                            let _ = h.flush();
                        }
                        Ok(Some(runtime::exec::ExecEvent::Exit { code })) => {
                            if code != 0 {
                                std::process::exit(code);
                            }
                            return Ok(());
                        }
                        Ok(Some(runtime::exec::ExecEvent::Error { message })) => {
                            anyhow::bail!("{}", message)
                        }
                        Err(_) => {}
                        _ => {}
                    }
                }
            }

            let code = loop {
                match handle.next_event(None) {
                    Ok(Some(runtime::exec::ExecEvent::Output(c))) => {
                        let out = std::io::stdout();
                        let mut h = out.lock();
                        let _ = h.write_all(c.data.as_bytes());
                        let _ = h.flush();
                    }
                    Ok(Some(runtime::exec::ExecEvent::Exit { code })) => break code,
                    Ok(Some(runtime::exec::ExecEvent::Error { message })) => {
                        anyhow::bail!("{}", message)
                    }
                    Ok(Some(runtime::exec::ExecEvent::Started { .. })) => {}
                    Ok(None) => break 0,
                    Err(e) => anyhow::bail!("{}", e),
                }
            };
            if code != 0 {
                std::process::exit(code);
            }
        } else {
            // Streamed as it comes: `nanosb exec … > file` works for any size
            // (a buffered exec stops at 64 MB). A reader that goes away
            // (`| head`) ends the command: Kill, and the exit a pipe gives.
            use std::io::Write as _;
            let mut handle = exec
                .start(&program, &arg_refs, opts)
                .map_err(|e| anyhow::anyhow!("{}", e))?;
            let code = loop {
                match handle.next_event(None) {
                    Ok(Some(runtime::exec::ExecEvent::Output(c))) => {
                        let written = match c.stream {
                            runtime::exec::Stream::Stdout => {
                                let mut h = std::io::stdout().lock();
                                h.write_all(c.data.as_bytes()).and_then(|()| h.flush())
                            }
                            runtime::exec::Stream::Stderr => {
                                std::io::stderr().lock().write_all(c.data.as_bytes())
                            }
                        };
                        if written.is_err_and(|e| e.kind() == std::io::ErrorKind::BrokenPipe) {
                            let _ = handle.kill();
                            std::process::exit(crate::EXIT_BROKEN_PIPE);
                        }
                    }
                    Ok(Some(runtime::exec::ExecEvent::Exit { code })) => break code,
                    Ok(Some(runtime::exec::ExecEvent::Error { message })) => {
                        anyhow::bail!("{}", message)
                    }
                    Ok(Some(runtime::exec::ExecEvent::Started { .. })) => {}
                    Ok(None) => anyhow::bail!("the exec channel closed before the command exited"),
                    Err(e) => anyhow::bail!("{}", e),
                }
            };
            if code != 0 {
                std::process::exit(code);
            }
        }
        Ok(())
    }

    /// List sandboxes
    async fn cmd_ps(all: bool, format: OutputFormat) -> anyhow::Result<()> {
        let mut supervised: Vec<SupervisedSandboxRow> = Vec::new();
        for dir in supervisor_sandbox_dirs() {
            let Some(name) = dir.file_name().map(|n| n.to_string_lossy().to_string()) else {
                continue;
            };
            if !dir.join("config.json").exists() {
                continue;
            }
            let client = crate::supervisor::client::SupervisorClient::at(dir.clone());
            let state = client.settled_state();
            let running = client.is_running();
            // `is_running` is authoritative: a persisted `running` state whose
            // supervisor is gone (dead/reused PID) must not display as Running.
            let status = if running {
                match state.as_ref().map(|s| &s.state) {
                    Some(crate::supervisor::SandboxState::Starting) => "Starting",
                    _ => "Running",
                }
            } else {
                match state.as_ref().map(|s| &s.state) {
                    Some(crate::supervisor::SandboxState::Error) => "Error",
                    _ => "Stopped",
                }
            }
            .to_string();
            if !all && status != "Running" {
                continue;
            }
            let image = std::fs::read_to_string(dir.join("config.json"))
                .ok()
                .and_then(|raw| serde_json::from_str::<runtime::config::SandboxConfig>(&raw).ok())
                .map(|c| c.image)
                .unwrap_or_default();
            let started_at = state
                .as_ref()
                .map(|s| s.started_at.clone())
                .unwrap_or_default();
            let created = chrono::DateTime::parse_from_rfc3339(&started_at)
                .map(|dt| format_duration(chrono::Utc::now() - dt.with_timezone(&chrono::Utc)))
                .unwrap_or_else(|_| "-".to_string());
            let exit_code = if running {
                None
            } else {
                state.as_ref().and_then(|s| s.exit_code)
            };
            supervised.push(SupervisedSandboxRow {
                name,
                image,
                status,
                exit_code,
                created,
            });
        }

        if supervised.is_empty() {
            match format {
                OutputFormat::Text => {
                    if all {
                        println!("No sandboxes found.");
                    } else {
                        println!("No running sandboxes. Use 'nanosb ps -a' to show all.");
                    }
                }
                OutputFormat::Json => {
                    println!("[]");
                }
            }
            return Ok(());
        }

        match format {
            OutputFormat::Text => {
                let mut rows: Vec<SandboxRow> = Vec::new();
                for row in supervised {
                    let shown = match row.exit_code {
                        Some(code) => format!("{} ({code})", row.status),
                        None => row.status.clone(),
                    };
                    let status_str = match row.status.as_str() {
                        "Running" => format!("{}", shown.green()),
                        "Starting" => format!("{}", shown.yellow()),
                        "Error" => format!("{}", shown.red()),
                        _ => format!("{}", shown.yellow()),
                    };
                    rows.push(SandboxRow {
                        id: "-".to_string(),
                        name: row.name,
                        image: row.image,
                        status: status_str,
                        created: row.created,
                    });
                }

                let table = Table::new(rows).to_string();
                println!("{}", table);
            }
            OutputFormat::Json => {
                let mut json: Vec<serde_json::Value> = Vec::new();
                for row in &supervised {
                    json.push(serde_json::json!({
                        "name": row.name,
                        "image": row.image,
                        "status": row.status,
                        "exit_code": row.exit_code,
                        "started": row.created,
                        "mode": "supervised",
                    }));
                }
                println!("{}", serde_json::to_string_pretty(&json)?);
            }
        }

        Ok(())
    }

    /// Pause a running sandbox.
    async fn cmd_pause(sandbox_id: &SandboxName, verbose: bool) -> anyhow::Result<()> {
        if verbose {
            eprintln!("Pausing sandbox '{}'", sandbox_id);
        }
        let client = nanosb_client::SandboxClient::for_sandbox(sandbox_id)
            .map_err(|e| anyhow::anyhow!("{e}"))?;
        client
            .sandbox(sandbox_id)
            .pause()
            .map_err(|e| anyhow::anyhow!("{e}"))?;
        println!("{} Paused {}", "✓".green(), sandbox_id.bold());
        Ok(())
    }

    /// Resume a paused sandbox.
    async fn cmd_resume(sandbox_id: &SandboxName, verbose: bool) -> anyhow::Result<()> {
        if verbose {
            eprintln!("Resuming sandbox '{}'", sandbox_id);
        }
        let client = nanosb_client::SandboxClient::for_sandbox(sandbox_id)
            .map_err(|e| anyhow::anyhow!("{e}"))?;
        client
            .sandbox(sandbox_id)
            .resume()
            .map_err(|e| anyhow::anyhow!("{e}"))?;
        println!("{} Resumed {}", "✓".green(), sandbox_id.bold());
        Ok(())
    }

    /// Stop a running sandbox
    async fn cmd_stop(sandbox_id: &ExistingName, yes: bool, verbose: bool) -> anyhow::Result<()> {
        {
            let client = sandbox_id.client();
            // Being started, with no supervisor yet that could be asked.
            let preparing =
                || nanosb_host::starting::under_way(client.sandbox_dir()) && !client.is_running();
            let until = std::time::Instant::now() + std::time::Duration::from_secs(10);
            let mut waited = false;
            while client.sandbox_dir().exists() && preparing() {
                let saving = nanosb_host::starting::saving_last_run(client.sandbox_dir());
                if !waited {
                    match saving {
                        true => eprintln!(
                            "Waiting until the last run of '{sandbox_id}' is saved to its project..."
                        ),
                        false => eprintln!("Waiting for the start of '{sandbox_id}'..."),
                    }
                }
                waited = true;
                if std::time::Instant::now() >= until {
                    if saving {
                        anyhow::bail!(
                            "sandbox '{sandbox_id}' does not run; its last run is still being saved to its project"
                        );
                    }
                    anyhow::bail!(
                        "sandbox '{sandbox_id}' is still being prepared (or cleared up after) and has no supervisor to stop. Try again in a moment, or end the program that starts it (nanosb, or the desktop app)"
                    );
                }
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            }
            // A VM whose supervisor was killed.
            let orphan = nanosb_host::supervisor::vm::end_orphan(client.sandbox_dir())
                .map_err(anyhow::Error::msg)?;
            // Or a start that was given up meanwhile: nothing runs any more.
            let given_up = waited && !client.is_running();
            if given_up || orphan != nanosb_host::supervisor::vm::Orphan::None {
                println!("{} Stopped {}", "✓".green(), sandbox_id.bold());
                return Ok(());
            }
            if client.sandbox_dir().exists() && client.is_running() {
                if let Some(ends) = nanosb_host::agent::ends_with_run(client.sandbox_dir()) {
                    let name = sandbox_id.to_string();
                    if !may_end(&name, &ends, "Stop it now?", yes)? {
                        anyhow::bail!("nothing was stopped");
                    }
                }
                if verbose {
                    eprintln!("Stopping supervisor sandbox '{}'", sandbox_id);
                }
                let told = client.boot_notices();
                let asked = client.read_state();
                client.stop(false).map_err(|e| anyhow::anyhow!("{}", e))?;
                // And as long as a save of its work moves on (Windows).
                let mut wait = nanosb_host::supervisor::save_progress::StopWait::new(
                    crate::supervisor::GRACEFUL_STOP_WAIT,
                );
                let mut reached = false;
                let mut said_saving = false;
                loop {
                    if client.over_since(asked.as_ref()) {
                        reached = true;
                        break;
                    }
                    let saving =
                        nanosb_host::supervisor::save_progress::moving(client.sandbox_dir());
                    if let (Some(p), false) = (saving, said_saving) {
                        eprintln!(
                            "Saving the sandbox's work to the project{}",
                            nanosb_host::supervisor::save_progress::size(p.moved_bytes)
                                .map_or_else(String::new, |size| format!(" ({size} so far)"))
                        );
                        said_saving = true;
                    }
                    if wait.over(client.sandbox_dir()) {
                        break;
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
                }
                if !reached {
                    anyhow::bail!(
                        "sandbox '{}' did not reach a terminal state within {}s (or while saving its work moved on); it may still be running",
                        sandbox_id,
                        crate::supervisor::GRACEFUL_STOP_WAIT.as_secs()
                    );
                }
                println!("{} Stopped {}", "✓".green(), sandbox_id.bold());
                if let Some(saved) = nanosb_host::deploy::saved_at_stop(client.sandbox_dir()) {
                    println!("{saved}");
                }
                // What the stop left undone.
                for n in client.boot_notices().iter().filter(|n| !told.contains(n)) {
                    eprintln!("{} {n}", "notice:".yellow());
                }
                return Ok(());
            }
        }

        anyhow::bail!("Sandbox not found: {sandbox_id}")
    }

    /// Remove a sandbox
    async fn cmd_rm(
        sandbox_id: &ExistingName,
        force: bool,
        discard_unsaved: bool,
    ) -> anyhow::Result<()> {
        {
            let client = sandbox_id.client();
            if client.sandbox_dir().exists() {
                if client.is_running() {
                    if !force {
                        anyhow::bail!(
                            "Sandbox {} is running. Use -f to force removal.",
                            sandbox_id
                        );
                    }
                    // Before it is stopped: it stays anyway.
                    if !discard_unsaved {
                        nanosb_host::deploy::refuse_removal(client.sandbox_dir())
                            .map_err(anyhow::Error::msg)?;
                    }
                    if nanosb_host::agent::ends_with_run(client.sandbox_dir()).is_some() {
                        let ended = nanosb_host::agent::ended_with_run(&sandbox_id.to_string());
                        eprintln!("{} {ended}", "notice:".yellow());
                    }
                    let asked = client.read_state();
                    let _ = client.stop(true);
                    // And as long as a save of its work moves on (Windows).
                    let mut wait = nanosb_host::supervisor::save_progress::StopWait::new(
                        crate::supervisor::GRACEFUL_STOP_WAIT,
                    );
                    let mut reached = false;
                    loop {
                        if client.over_since(asked.as_ref()) {
                            reached = true;
                            break;
                        }
                        if wait.over(client.sandbox_dir()) || !client.is_running() {
                            reached |= client.read_state().is_some_and(|s| {
                                matches!(
                                    s.state,
                                    crate::supervisor::SandboxState::Stopped
                                        | crate::supervisor::SandboxState::Error
                                )
                            });
                            break;
                        }
                        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
                    }
                    if !reached {
                        anyhow::bail!(
                            "sandbox '{}' did not stop; leaving it on disk for `nanosb gc`",
                            sandbox_id
                        );
                    }
                }
                // From here on nobody starts it.
                let held = nanosb_host::starting::hold(
                    client.sandbox_dir(),
                    nanosb_host::starting::REMOVE_WAIT,
                )?;
                if !discard_unsaved {
                    nanosb_host::deploy::refuse_removal(client.sandbox_dir())
                        .map_err(anyhow::Error::msg)?;
                }
                // Never under the VM of a supervisor that was killed.
                nanosb_host::supervisor::vm::end_orphan(client.sandbox_dir())
                    .map_err(anyhow::Error::msg)?;
                let clones = nanosb_host::clone_ops::clones_of(client.sandbox_dir());
                held.remove_anyway(&crate::supervisor::sandboxes_root())?;
                println!("{} Removed {}", "✓".green(), sandbox_id.bold());
                for clone in clones {
                    println!(
                        "Its project clone stays at {}. {}.",
                        clone.display(),
                        nanosb_host::clone_ops::how_to_save(&clone.to_string_lossy())
                    );
                }
                return Ok(());
            }
        }

        anyhow::bail!("Sandbox not found: {sandbox_id}")
    }

    /// Spawn a supervisor for a sandbox spec (host-side / shim entrypoint).
    async fn cmd_supervise(
        name: &SandboxName,
        spec_path: &str,
        foreground: bool,
    ) -> anyhow::Result<()> {
        let raw = if spec_path == "-" {
            use std::io::Read;
            let mut s = String::new();
            std::io::stdin().read_to_string(&mut s)?;
            s
        } else {
            std::fs::read_to_string(spec_path)?
        };
        let mut spec: nanosb_protocol::SandboxSpec = serde_json::from_str(&raw)?;
        // The CLI `--name` is authoritative for the sandbox identity.
        spec.name = Some(name.to_string());
        // Before anything of the sandbox is touched, and until it runs.
        let dir = nanosb_host::supervisor::sandbox_dir(name);
        let starting = nanosb_host::starting::claim(&dir)?;
        let sp = nanosb_cli::deploy::prepare_supervisor_spawn(&spec, &starting)?;

        // Default: detached supervisor; report the pid as soon as `state.json`
        // is this run's. Until then the start is claimed.
        if !foreground {
            let spawned = nanosb_cli::deploy::spawn_supervisor(
                &sp.name,
                &sp.config_json,
                &sp.extra_mounts_json,
                &sp.boot_env_json,
                &sp.origin_json,
                sp.timeout_secs,
                &starting,
            )?;
            spawned.wait_for_state(&crate::supervisor::client::SupervisorClient::new(&sp.name))?;
            println!("{}", spawned.pid);
            return Ok(());
        }

        // Foreground: own + reap the supervisor in the caller's process tree.
        // `_owned` must outlive the child: it is held until process exit.
        let (mut child, spawned, _owned) =
            nanosb_cli::deploy::spawn_supervisor_foreground(&sp, &starting)?;
        let pid = child.id();
        // Readiness handshake: report only once the sandbox is Running.
        if let Err(e) = nanosb_cli::deploy::wait_for_running(
            &sp.name,
            &spawned,
            nanosb_cli::deploy::SUPERVISOR_START_TIMEOUT_SECS,
        ) {
            // One that ends by itself removes the folder of an ephemeral
            // sandbox, for which it needs the claim.
            drop(starting);
            let until = std::time::Instant::now() + std::time::Duration::from_secs(2);
            while child.try_wait()?.is_none() && std::time::Instant::now() < until {
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            let _ = child.kill();
            let _ = child.wait();
            return Err(e);
        }
        drop(starting);
        // Stable ownership signal for an external parent (the shim).
        nanosb_cli::deploy::write_foreground_pid(&mut child, &sp.sandbox_dir)?;
        println!("{}", pid);
        // SIGCHLD-correct: reap and map the supervisor exit to the task exit.
        let status = child.wait()?;
        nanosb_cli::deploy::remove_foreground_pid(pid, &sp.sandbox_dir);
        std::process::exit(nanosb_cli::deploy::exit_code_from_status(status));
    }

    async fn cmd_capacity(format: OutputFormat) -> anyhow::Result<()> {
        use nanosb_host::capacity::{format_bytes, scan_usage, HostBudget, HostCapacity};

        let cap = HostCapacity::detect();
        let budget = HostBudget::resolve();
        let usage = scan_usage();

        let mut rows: Vec<(String, u32, u64, String)> = Vec::new();
        for dir in supervisor_sandbox_dirs() {
            let Some(name) = dir.file_name().map(|n| n.to_string_lossy().to_string()) else {
                continue;
            };
            let cfg_path = dir.join("config.json");
            if !cfg_path.exists() {
                continue;
            }
            let (cpus, memory_mb) = std::fs::read_to_string(&cfg_path)
                .ok()
                .and_then(|raw| serde_json::from_str::<serde_json::Value>(&raw).ok())
                .map(|v| {
                    (
                        v.get("cpus").and_then(|x| x.as_u64()).unwrap_or(0) as u32,
                        v.get("memory_mb").and_then(|x| x.as_u64()).unwrap_or(0),
                    )
                })
                .unwrap_or((0, 0));
            let client = crate::supervisor::client::SupervisorClient::new(&name);
            let state = client.settled_state();
            let running = client.is_running();
            let status = if running {
                match state.as_ref().map(|s| &s.state) {
                    Some(crate::supervisor::SandboxState::Starting) => "Starting",
                    _ => "Running",
                }
            } else {
                match state.as_ref().map(|s| &s.state) {
                    Some(crate::supervisor::SandboxState::Error) => "Error",
                    _ => "Stopped",
                }
            }
            .to_string();
            rows.push((name, cpus, memory_mb, status));
        }

        match format {
            OutputFormat::Json => {
                let json = serde_json::json!({
                    "host": {
                        "cpu_count": cap.cpu_count,
                        "memory_total_bytes": cap.memory_total_bytes,
                        "memory_available_bytes": cap.memory_available_bytes,
                        "disk_free_bytes": cap.disk_free_bytes,
                    },
                    "budget": {
                        "enabled": budget.enabled,
                        "max_vms": budget.max_vms,
                        "memory_mb": budget.memory_mb,
                        "cpus": budget.cpus,
                        "disk_min_free_mb": budget.disk_min_free_mb,
                        "sandbox_disk_mb": budget.sandbox_disk_mb,
                    },
                    "usage": {
                        "vms": usage.vms,
                        "memory_mb": usage.memory_mb,
                        "cpus": usage.cpus,
                    },
                    "sandboxes": rows.iter().map(|(n, c, m, s)| serde_json::json!({
                        "name": n, "cpus": c, "memory_mb": m, "status": s
                    })).collect::<Vec<_>>(),
                });
                println!("{}", serde_json::to_string_pretty(&json)?);
            }
            OutputFormat::Text => {
                println!("Host capacity");
                println!("  CPUs:      {}", cap.cpu_count);
                println!(
                    "  Memory:    {}",
                    cap.memory_total_bytes
                        .map(format_bytes)
                        .unwrap_or_else(|| "unknown".to_string())
                );
                if let Some(a) = cap.memory_available_bytes {
                    println!("  Available: {}", format_bytes(a));
                }
                println!(
                    "  Disk free: {}",
                    cap.disk_free_bytes
                        .map(format_bytes)
                        .unwrap_or_else(|| "unknown".to_string())
                );
                println!();
                println!("Admission budget (NANOSB_* overrides; NANOSB_ADMISSION=off disables)");
                println!("  Enabled:   {}", budget.enabled);
                println!(
                    "  Max VMs:   {}",
                    budget
                        .max_vms
                        .map(|v| v.to_string())
                        .unwrap_or_else(|| "unlimited".to_string())
                );
                println!(
                    "  Memory:    {}",
                    budget
                        .memory_mb
                        .map(|v| format!("{v} MiB"))
                        .unwrap_or_else(|| "unlimited".to_string())
                );
                println!(
                    "  CPUs:      {}",
                    budget
                        .cpus
                        .map(|v| v.to_string())
                        .unwrap_or_else(|| "unlimited".to_string())
                );
                println!(
                    "  Disk min:  {}",
                    budget
                        .disk_min_free_mb
                        .map(|v| format!("{v} MiB"))
                        .unwrap_or_else(|| "unlimited".to_string())
                );
                println!(
                    "  Sandbox disk: {}",
                    budget
                        .sandbox_disk_mb
                        .map(|v| format!("{v} MiB"))
                        .unwrap_or_else(|| "unlimited".to_string())
                );
                println!();
                println!("Usage (live supervisors)");
                println!("  VMs:       {}", usage.vms);
                println!("  Memory:    {} MiB", usage.memory_mb);
                println!("  CPUs:      {}", usage.cpus);
                println!();
                if rows.is_empty() {
                    println!("No sandboxes.");
                } else {
                    println!("{:<24} {:>5} {:>11}  STATUS", "NAME", "CPUS", "MEMORY");
                    for (n, c, m, s) in &rows {
                        println!("{:<24} {:>5} {:>11}  {}", n, c, format!("{m} MiB"), s);
                    }
                }
            }
        }
        Ok(())
    }

    async fn cmd_doctor(format: OutputFormat) -> anyhow::Result<()> {
        use nanosb_host::doctor;

        // The checks the desktop app's startup screen and the TUI's
        // pre-launch check run too (`nanosb_host::doctor`): this computer,
        // then the runtime files where the runtime looks for them
        // (`NANOSB_RUNTIME_DIR` when set), then this program's entitlement.
        // Windows: the runtime's machine and support-file checks
        // (`nanosb_cli::doctor`).
        let home = nanosb_host::supervisor::nanosb_home();
        let checks = nanosb_cli::doctor::cli_checks().await;

        // The CLI and the desktop app are separate installations sharing
        // $NANOSB_HOME's data; say when one is too old to share it safely.
        let cli_version = env!("CARGO_PKG_VERSION");
        let desktop_version = nanosb_host::installations::desktop_runtime_versions(&home)
            .into_iter()
            .next();
        let sharing = nanosb_host::installations::sharing_warnings(
            Some(cli_version),
            desktop_version.as_deref(),
        );

        match format {
            OutputFormat::Text => {
                print_doctor_results(&checks);
                println!("Installations:");
                println!("  nanosb command   {cli_version}");
                match &desktop_version {
                    Some(v) => println!(
                        "  desktop app      {v} (runtime in {})",
                        nanosb_host::installations::desktop_runtime_dir(&home, v).display()
                    ),
                    None => println!("  desktop app      not installed"),
                }
                for w in &sharing {
                    println!("  {} {}", "[!]".yellow().bold(), w);
                }
                println!();
            }
            OutputFormat::Json => {
                let mut json = doctor_results_to_json(&checks);
                json["installations"] = serde_json::json!({
                    "cli": cli_version,
                    "desktop": desktop_version,
                    "warnings": sharing,
                });
                println!("{}", serde_json::to_string_pretty(&json)?);
            }
        }

        if doctor::passed(&checks) {
            Ok(())
        } else {
            std::process::exit(1);
        }
    }

    /// Print doctor results as colored checklist
    fn print_doctor_results(checks: &[nanosb_host::doctor::Check]) {
        use nanosb_host::doctor::Status;
        println!();
        println!("Checking runtime prerequisites...");
        println!();

        let (mut passed, mut errors, mut warnings) = (0u32, 0u32, 0u32);
        for c in checks {
            match c.status {
                Status::Ok => {
                    passed += 1;
                    println!("  {} {}: {}", "[✓]".green().bold(), c.name, c.message);
                }
                Status::Warn => {
                    passed += 1;
                    warnings += 1;
                    println!("  {} {}: {}", "[!]".yellow().bold(), c.name, c.message);
                }
                Status::Fail => {
                    errors += 1;
                    println!("  {} {}: {}", "[✗]".red().bold(), c.name, c.message);
                }
            }
            if c.status != Status::Ok {
                if let Some(fix) = &c.fix {
                    println!("      {}: {}", "Fix".yellow(), fix);
                }
                if let Some(cmd) = &c.command {
                    println!("      {}", cmd);
                }
            }
        }

        println!();
        println!(
            "{} checks passed, {} errors, {} warnings",
            passed, errors, warnings
        );
        println!();

        if errors == 0 {
            println!("{}", "Ready to run sandboxes.".green());
            let logs_dir = logs_dir();
            println!("  Logs: {}", logs_dir.display());
        } else {
            println!("{}", "Cannot run sandboxes. Fix the errors above.".red());
        }
        println!();
    }

    /// `--format json`: the original shape (`ok`, `platform`, `arch`,
    /// `errors` with `check` / `message` / `fix_hint`, `warnings`) plus
    /// `checks`, every check with its `id`, `status`, `fix` and `command`.
    fn doctor_results_to_json(checks: &[nanosb_host::doctor::Check]) -> serde_json::Value {
        use nanosb_host::doctor::Status;
        serde_json::json!({
            "ok": nanosb_host::doctor::passed(checks),
            "platform": std::env::consts::OS,
            "arch": std::env::consts::ARCH,
            "errors": checks.iter().filter(|c| c.status == Status::Fail).map(|c| {
                serde_json::json!({
                    "check": c.name,
                    "message": c.message,
                    "fix_hint": c.hint(),
                })
            }).collect::<Vec<_>>(),
            "warnings": checks
                .iter()
                .filter(|c| c.status == Status::Warn)
                .map(|c| match c.hint() {
                    Some(h) => format!("{}: {} {h}", c.name, c.message),
                    None => format!("{}: {}", c.name, c.message),
                })
                .collect::<Vec<_>>(),
            "checks": checks,
        })
    }

    /// Prune the image/blob cache to reclaim disk space.
    async fn cmd_cache_prune(all: bool, format: OutputFormat) -> anyhow::Result<()> {
        let manager = ImageManager::with_default_cache()?;
        let result = manager.prune(all)?;

        match format {
            OutputFormat::Text => {
                if result.orphaned_bundles > 0 {
                    println!(
                        "Orphaned bundles removed: {} ({})",
                        result.orphaned_bundles,
                        format_bytes(result.orphaned_bundles_bytes)
                    );
                }
                if result.decompressed_tars > 0 {
                    println!(
                        "Decompressed tars removed: {} ({})",
                        result.decompressed_tars,
                        format_bytes(result.decompressed_tars_bytes)
                    );
                }
                if result.stale_temps > 0 {
                    println!(
                        "Stale temp files removed: {} ({})",
                        result.stale_temps,
                        format_bytes(result.stale_temps_bytes)
                    );
                }
                if all {
                    if result.blobs > 0 {
                        println!(
                            "Blobs removed: {} ({})",
                            result.blobs,
                            format_bytes(result.blobs_bytes)
                        );
                    }
                    if result.manifests > 0 {
                        println!("Manifests removed: {}", result.manifests);
                    }
                }

                if result.total_bytes > 0 {
                    println!(
                        "\n{} Total reclaimed: {}",
                        "✓".green(),
                        format_bytes(result.total_bytes).bold()
                    );
                } else {
                    println!("Cache is clean — nothing to prune.");
                }
            }
            OutputFormat::Json => {
                println!("{}", serde_json::to_string_pretty(&result)?);
            }
        }

        Ok(())
    }

    /// Clean up stale project clones and list project branches.
    async fn cmd_cleanup(
        project: Option<&str>,
        only: Option<&str>,
        dry_run: bool,
    ) -> anyhow::Result<()> {
        let project_path = match project {
            Some(p) => std::path::PathBuf::from(p),
            None => std::env::current_dir()?,
        };

        let canonical_path = project_path
            .canonicalize()
            .unwrap_or_else(|_| project_path.clone());
        // (Only of this home: whether a sandbox works in one of another can't be told
        // here.)
        let mut clone_dirs = vec![sandbox::project::clones_dir(&canonical_path)];
        clone_dirs.retain(|d| d.exists());
        if only.is_none() {
            if let Some(line) = nanosb_host::clone_ops::clones_elsewhere(Some(&canonical_path)) {
                println!("{line}");
            }
        }
        let mut canonical_path = canonical_path;
        let mut project_path = project_path;
        let only = match only {
            Some(path) => {
                let (dir, clone) = nanosb_host::clone_ops::one_clone(std::path::Path::new(path))
                    .map_err(anyhow::Error::msg)?;
                clone_dirs = vec![dir];
                let given = project.is_some().then_some(canonical_path.as_path());
                let of = nanosb_host::clone_ops::project_for(&clone, given, &canonical_path)
                    .map_err(anyhow::Error::msg)?;
                canonical_path = of.path;
                project_path = canonical_path.clone();
                Some(clone)
            }
            None => None,
        };
        if clone_dirs.is_empty() {
            println!("No nanosb clones found for {}", project_path.display());
            return Ok(());
        }

        let layout = sandbox::ProjectMount::detect(&canonical_path)
            .map_err(|e| anyhow::anyhow!("cannot read {}: {}", project_path.display(), e))?;
        let configs = nanosb_host::clone_ops::sandbox_config_texts(
            &crate::supervisor::nanosb_home().join("sandboxes"),
        );
        let mut cleaned = 0;
        let mut kept = 0;
        // A start that has not said yet what it works in is waited for: once, not for
        // each clone.
        let until = std::time::Instant::now() + nanosb_host::clone_ops::RECORDS_WAIT;
        let left = || until.saturating_duration_since(std::time::Instant::now());
        let sandboxes = crate::supervisor::nanosb_home().join("sandboxes");
        if !dry_run {
            for stays in clone_dirs
                .iter()
                .flat_map(|d| sandbox::project::sweep_removed(d))
            {
                println!("Not moved back: {stays}");
            }
        }
        for clones in clone_dirs
            .iter()
            .filter_map(|d| sandbox::project::clones_in(d).ok())
        {
            for clone_path in clones {
                if only.as_ref().is_some_and(|c| *c != clone_path) {
                    continue;
                }
                let name = clone_path
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned();
                use nanosb_host::clone_ops::{running_user_within, why_busy};
                let user = running_user_within(&sandboxes, &clone_path, left(), &|| false);
                if let Some(user) = user {
                    println!(
                        "Skipping clone {name}: {}",
                        why_busy(&sandboxes, &user, &clone_path)
                    );
                    continue;
                }
                let own = match nanosb_host::agent::only_user(&sandboxes, &clone_path, left()) {
                    Ok(own) => own,
                    Err(why) => {
                        println!("Skipping clone {name}: {why}");
                        continue;
                    }
                };
                // Never a clone that a saved session goes on in, of whatever project.
                // One that no resume takes is saved when the user names it.
                let sessions = sandbox::session::NamedIn::all(&clone_path);
                let wanted =
                    |s: &&sandbox::session::NamedIn| only.is_none() || s.resumes(&clone_path);
                if let Some(session) = sessions.iter().find(wanted) {
                    println!("Skipping clone referenced by a session: {name}");
                    if only.is_some() {
                        println!("  {}", session.how_to_resume());
                    }
                    continue;
                }
                let stuck = own.as_deref().filter(|own| {
                    let dir = nanosb_protocol::dir_of(&sandboxes, own);
                    nanosb_host::agent::needs_clone(&dir, &clone_path)
                });
                let stuck = stuck.map(|own| {
                    let name = nanosb_platform::shell::word_or(own, "name");
                    format!("the sandbox '{own}' can't be started without it (`nanosb rm {name}` removes what is left of it)")
                });
                if dry_run {
                    println!("Would clean clone: {}", name);
                    if let Some(stuck) = stuck {
                        println!("  Then {stuck}");
                    }
                    continue;
                }
                println!("Cleaning up stale clone: {}", name);
                // Auto-commit, fetch back and remove, as a teardown does:
                // each sub-clone of a multi-repo project on its own; the
                // ref is the sandbox's own `refs/nanosb/<id>` or a new
                // `refs/nanosb/<id>-moved-<n>`, never one named after the
                // clone's HEAD (that may be another sandbox's). A clone
                // whose work could not all be saved is kept.
                // Its sandbox's `nanosb.branch` label, when a saved config names it.
                let branch = nanosb_host::clone_ops::leftover_branch(&configs, &clone_path);
                // Not under a sandbox that was made or started meanwhile.
                use nanosb_host::agent::Own;
                let whose = own.as_deref().map_or(Own::Nobody, Own::Sandbox);
                let saved = nanosb_host::agent::end_clone(&sandboxes, whose, &clone_path, || {
                    // (The sessions above were read a while ago.)
                    let wanted = nanosb_host::clone_ops::still_wanted(&clone_path, only.is_some());
                    if let Some(why) = wanted {
                        return Err(why);
                    }
                    sandbox::project::save_leftover_clone(&layout, &clone_path, branch.as_deref())
                });
                let saved = saved.and_then(|end| match end {
                    nanosb_host::agent::CloneEnd::Saved(notes) => Ok(notes),
                    nanosb_host::agent::CloneEnd::Shared(shared) => Err(shared.kept()),
                });
                match saved {
                    Ok(notes) => {
                        for note in notes {
                            println!("  {}", note);
                        }
                        if let Some(stuck) = stuck {
                            println!("  Its work is saved, and {stuck}");
                        }
                        for session in sessions {
                            if let Err(why) = session.forget(&clone_path) {
                                println!("  A saved session still names it: {why}");
                            }
                        }
                        cleaned += 1;
                    }
                    Err(why) => {
                        println!("  Kept: {}", why);
                        kept += 1;
                    }
                }
            }
        }
        if kept > 0 && only.is_none() {
            println!(
                "If the project was moved: `nanosb cleanup --project <folder> --clone <path>`."
            );
        }

        // Remove empty clones dirs
        for clones in &clone_dirs {
            sandbox::project::drop_empty_clones_dir(clones);
        }

        // List nanosb branches
        let output = nanosb_cli::gitcmd::UserRepo::of(&project_path, None).and_then(|repo| {
            nanosb_cli::gitcmd::At::Own(&repo)
                .git()
                .args([
                    "for-each-ref",
                    "--format=%(refname)",
                    "refs/heads/nanosb/",
                    "refs/nanosb/",
                    "refs/nanosb-more/",
                ])
                .output()
                .map_err(|e| e.to_string())
        });

        if let Ok(out) = output {
            let branches = String::from_utf8_lossy(&out.stdout);
            if !branches.trim().is_empty() {
                println!("\nNanosb branches and saved work:");
                for line in branches.lines() {
                    println!("  {}", line.trim());
                }
                println!(
                    "\nTo merge saved work: git merge <ref>. To delete what is merged: git branch -d <branch>, git update-ref -d <ref>"
                );
            }
        }

        println!("\nCleaned up {} clone(s).", cleaned);
        if kept > 0 {
            println!(
                "Kept {} clone(s) whose work could not all be saved (see above).",
                kept
            );
        }
        Ok(())
    }

    /// Reclaim disk: dead supervisor dirs, unreferenced clones, expired sessions.
    async fn cmd_gc(dry_run: bool) -> anyhow::Result<()> {
        let root = crate::supervisor::nanosb_home();

        // Collect all clone paths referenced by any saved session.
        let mut referenced = sandbox::session::named_clones();

        // The sandboxes' saved configs, read before step 1 removes dead
        // ones: they name each clone's branch (`nanosb.branch`).
        let configs = nanosb_host::clone_ops::sandbox_config_texts(&root.join("sandboxes"));

        // 1. Dead supervisor dirs: only those proven dead (stopped, crashed
        // or never started, never with an answering control socket; see
        // `nanosb_host::disk::gc_may_be_live`), the same scan as the TUI's
        // and the desktop's /gc.
        let now = std::time::SystemTime::now();
        let scan = nanosb_host::disk::gc_scan_at(&root, now);
        let dir_name = |dir: &std::path::Path| {
            dir.file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_default()
        };
        if let Some(line) = nanosb_host::disk::kept_line(&scan.kept) {
            println!("{line}");
        }
        let mut removed_dirs = 0usize;
        let mut failed_dirs = 0usize;
        if dry_run {
            for dir in &scan.dead_dirs {
                removed_dirs += 1;
                println!("Would remove dead supervisor dir: {}", dir_name(dir));
            }
        } else {
            for (dir, result) in nanosb_host::disk::gc_remove(&root, &scan.dead_dirs) {
                match result {
                    Ok(()) => {
                        removed_dirs += 1;
                        println!("Removed dead supervisor dir: {}", dir_name(&dir));
                    }
                    Err(e) => {
                        failed_dirs += 1;
                        eprintln!(
                            "Failed to remove dead supervisor dir {}: {}",
                            dir.display(),
                            e
                        );
                    }
                }
            }
        }

        // 2. Unreferenced clones.
        // Conservative: if any supervised sandbox may be running (the same
        // fail-safe liveness as step 1), skip clone GC entirely (a live
        // sandbox's clone may not yet be in a saved session).
        let any_running = supervisor_sandbox_dirs()
            .iter()
            .any(|d| nanosb_host::disk::gc_may_be_live(d, now));
        let mut removed_clones = 0usize;
        let mut kept_clones = 0usize;
        // Clones the desktop app's panes hold are referenced too; an
        // unreadable workspace.json leaves every clone alone (fail closed).
        let desktop = nanosb_host::disk::desktop_clones(&root);
        if any_running {
            println!("Skipping clone GC: a supervised sandbox may be running.");
        } else if let Err(why) = &desktop {
            println!("Skipping clone GC: {}", why);
        } else if let Ok(desktop) = desktop {
            referenced.extend(desktop);
            // Each clone is saved first (auto-commit, fetch back to the
            // project's `refs/nanosb/*`, as a teardown does) and removed only
            // when everything in it was saved.
            if !dry_run {
                for project in std::fs::read_dir(sandbox::project::clones_root())
                    .into_iter()
                    .flat_map(|projects| projects.flatten())
                {
                    for stays in sandbox::project::sweep_removed(&project.path()) {
                        println!("Not moved back: {stays}");
                    }
                }
            }
            for clone in nanosb_host::clone_ops::kept_clones() {
                println!(
                    "Left the clone you chose to keep: {} (`nanosb cleanup` in its project saves and removes it)",
                    clone.display()
                );
            }
            // Only of this home: whether a sandbox works in one of another can't be
            // told here.
            let clones = sandbox::project::clones_root();
            for dir in nanosb_host::disk::gc_clone_candidates(&clones, &referenced) {
                if dry_run {
                    removed_clones += 1;
                    println!(
                        "Would save and remove unreferenced clone: {}",
                        dir.display()
                    );
                    continue;
                }
                match nanosb_host::disk::gc_save_clone(&root, &dir, &configs) {
                    Ok(notes) => {
                        removed_clones += 1;
                        println!("Saved and removed unreferenced clone: {}", dir.display());
                        for note in notes {
                            println!("  {}", note);
                        }
                    }
                    Err(why) => {
                        kept_clones += 1;
                        println!("Kept clone {}: {}", dir.display(), why);
                    }
                }
            }
        }

        if let Some(line) = nanosb_host::clone_ops::clones_elsewhere(None) {
            println!("{line}");
        }

        // 3. gvproxy processes of sandboxes whose supervisor was killed.
        let mut killed_gvproxy = 0usize;
        let ps = std::process::Command::new("ps")
            .args(["-ww", "-eo", "pid=,ppid=,command="])
            .output();
        let list = ps.map(|ps| ps.stdout).unwrap_or_default();
        for pid in nanosb_host::left_gvproxy::in_list(&String::from_utf8_lossy(&list)) {
            if dry_run {
                killed_gvproxy += 1;
                println!("Would kill orphaned gvproxy (pid {})", pid);
                continue;
            }
            match nanosb_platform::process::terminate(
                pid,
                nanosb_platform::process::StopKind::Graceful,
            ) {
                Ok(()) => {
                    killed_gvproxy += 1;
                    println!("Killed orphaned gvproxy (pid {})", pid);
                }
                Err(e) => eprintln!("Failed to kill orphaned gvproxy (pid {}): {}", pid, e),
            }
        }

        println!(
            "\n{}: {} supervisor dir(s), {} clone tree(s), {} orphaned gvproxy process(es).",
            if dry_run { "GC dry-run" } else { "GC complete" },
            removed_dirs,
            removed_clones,
            killed_gvproxy
        );
        if kept_clones > 0 {
            println!(
                "Kept {} clone(s) whose work could not all be saved (see above).",
                kept_clones
            );
        }
        if failed_dirs > 0 {
            anyhow::bail!(
                "{} dead supervisor dir(s) could not be removed (see above)",
                failed_dirs
            );
        }
        Ok(())
    }

    /// List saved sessions for the current or provided project path.
    async fn cmd_sessions(project: Option<&str>, format: OutputFormat) -> anyhow::Result<()> {
        fn format_age_precise(dt: &chrono::DateTime<chrono::Utc>) -> String {
            let now = chrono::Utc::now();
            let duration = now.signed_duration_since(*dt);
            let secs = duration.num_seconds();

            if secs < 60 {
                format!("{}s ago", secs.max(0))
            } else if secs < 3600 {
                format!("{}m ago", duration.num_minutes())
            } else if secs < 86_400 {
                format!("{}h ago", duration.num_hours())
            } else {
                format!("{}d ago", duration.num_days())
            }
        }

        let project_path = match project {
            Some(p) => std::path::PathBuf::from(p),
            None => std::env::current_dir()?,
        };

        let sessions = sandbox::session::Session::list(&project_path);

        match format {
            OutputFormat::Text => {
                if sessions.is_empty() {
                    println!("No saved sessions for {}", project_path.display());
                    return Ok(());
                }

                let rows: Vec<SessionRow> = sessions
                    .iter()
                    .map(|entry| SessionRow {
                        id: entry.id.clone(),
                        updated_at: entry
                            .session
                            .updated_at
                            .with_timezone(&chrono::Local)
                            .format("%Y-%m-%d %H:%M:%S")
                            .to_string(),
                        updated: format_age_precise(&entry.session.updated_at),
                        panels: entry.session.panels.len(),
                        summary: entry.session.summary(),
                    })
                    .collect();

                println!("Project: {}", project_path.display());
                println!("{}", Table::new(rows));
                println!("\nResume latest: nanosb -r");
                println!("Resume specific: nanosb --session <id>");
                let theirs = sessions.iter().filter(|entry| entry.elsewhere);
                let theirs: Vec<&str> = theirs.map(|entry| &*entry.id).collect();
                if let Some(home) = sandbox::project::other_home().filter(|_| !theirs.is_empty()) {
                    println!(
                        "In {}, where nanosb v0.3.0 left them (a resume goes on in a copy of the session and its clones): {}",
                        home.display(),
                        theirs.join(", ")
                    );
                }
            }
            OutputFormat::Json => {
                let json_sessions: Vec<_> = sessions
                    .iter()
                    .map(|entry| {
                        serde_json::json!({
                            "id": entry.id,
                            "created_at": entry.session.created_at,
                            "updated_at": entry.session.updated_at,
                            "updated": format_age_precise(&entry.session.updated_at),
                            "panels": entry.session.panels.len(),
                            "summary": entry.session.summary(),
                        })
                    })
                    .collect();

                let out = serde_json::json!({
                    "project": project_path,
                    "sessions": json_sessions,
                });
                println!("{}", serde_json::to_string_pretty(&out)?);
            }
        }

        Ok(())
    }

    async fn cmd_projects(format: OutputFormat) -> anyhow::Result<()> {
        fn format_age_precise(dt: &chrono::DateTime<chrono::Utc>) -> String {
            let now = chrono::Utc::now();
            let duration = now.signed_duration_since(*dt);
            let secs = duration.num_seconds();
            if secs < 60 {
                format!("{}s ago", secs.max(0))
            } else if secs < 3600 {
                format!("{}m ago", duration.num_minutes())
            } else if secs < 86_400 {
                format!("{}h ago", duration.num_hours())
            } else {
                format!("{}d ago", duration.num_days())
            }
        }

        let registry = sandbox::ProjectRegistry::load();
        let projects = registry.list();

        match format {
            OutputFormat::Text => {
                if projects.is_empty() {
                    println!(
                        "No projects registered. Launch nanosb with --project to register one."
                    );
                    return Ok(());
                }

                #[derive(tabled::Tabled)]
                struct ProjectRow {
                    #[tabled(rename = "PATH")]
                    path: String,
                    #[tabled(rename = "NAME")]
                    name: String,
                    #[tabled(rename = "LAST USED")]
                    last_used: String,
                    #[tabled(rename = "AGE")]
                    age: String,
                }

                let rows: Vec<ProjectRow> = projects
                    .iter()
                    .map(|entry| ProjectRow {
                        path: entry.path.clone(),
                        name: entry.display_name.clone(),
                        last_used: entry
                            .last_used
                            .with_timezone(&chrono::Local)
                            .format("%Y-%m-%d %H:%M:%S")
                            .to_string(),
                        age: format_age_precise(&entry.last_used),
                    })
                    .collect();

                println!("{}", tabled::Table::new(rows));
            }
            OutputFormat::Json => {
                let json_projects: Vec<_> = projects
                    .iter()
                    .map(|entry| {
                        serde_json::json!({
                            "path": entry.path,
                            "display_name": entry.display_name,
                            "last_used": entry.last_used,
                        })
                    })
                    .collect();
                let out = serde_json::json!({ "projects": json_projects });
                println!("{}", serde_json::to_string_pretty(&out)?);
            }
        }

        Ok(())
    }

    async fn cmd_projects_forget(path: &str, format: OutputFormat) -> anyhow::Result<()> {
        let mut registry = sandbox::ProjectRegistry::load();
        let path = std::path::Path::new(path);
        let removed = registry.forget(path);

        match format {
            OutputFormat::Text => {
                if removed {
                    println!("Removed '{}' from project registry.", path.display());
                } else {
                    println!("Project '{}' was not in the registry.", path.display());
                }
            }
            OutputFormat::Json => {
                let out = serde_json::json!({
                    "removed": removed,
                    "path": path.to_string_lossy(),
                });
                println!("{}", serde_json::to_string_pretty(&out)?);
            }
        }

        Ok(())
    }

    /// Run preflight validation, showing doctor output on failure.
    /// Returns the logs directory: `~/.nanosandbox/logs/` on all platforms.
    fn logs_dir() -> std::path::PathBuf {
        nanosb_platform::sys::nanosb_home().join("logs")
    }

    /// Remove log files older than `retention_days` from the given directory.
    fn cleanup_old_logs(dir: &std::path::Path, retention_days: u64) {
        let cutoff = std::time::SystemTime::now()
            - std::time::Duration::from_secs(retention_days * 24 * 60 * 60);

        let entries = match std::fs::read_dir(dir) {
            Ok(e) => e,
            Err(_) => return,
        };

        for entry in entries.flatten() {
            let path = entry.path();
            let _name = match path.file_name().and_then(|n| n.to_str()) {
                Some(n) if n.starts_with("nanosb.") || n.starts_with("vm-") => n,
                _ => continue,
            };

            if let Ok(metadata) = path.metadata() {
                if let Ok(modified) = metadata.modified() {
                    if modified < cutoff {
                        let _ = std::fs::remove_file(&path);
                    }
                }
            }
        }
    }
}

/// Strip terminal escape strings a malicious guest could use to drive the host
/// terminal: OSC (clipboard OSC 52, hyperlinks, window title) and DCS/APC/PM/SOS.
/// Colour CSI is kept (it is the point of a console log).
fn strip_terminal_escapes(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' {
            match chars.peek() {
                Some(']') => {
                    chars.next();
                    while let Some(c2) = chars.next() {
                        if c2 == '\u{7}' {
                            break;
                        }
                        if c2 == '\u{1b}' && chars.peek() == Some(&'\\') {
                            chars.next();
                            break;
                        }
                    }
                    continue;
                }
                Some('P') | Some('X') | Some('^') | Some('_') => {
                    chars.next();
                    while let Some(c2) = chars.next() {
                        if c2 == '\u{1b}' && chars.peek() == Some(&'\\') {
                            chars.next();
                            break;
                        }
                    }
                    continue;
                }
                _ => {}
            }
        }
        out.push(c);
    }
    out
}

#[cfg(test)]
mod escape_tests {
    use super::strip_terminal_escapes;

    #[test]
    fn strips_osc52_and_keeps_text() {
        assert_eq!(
            strip_terminal_escapes("hi\x1b]52;c;Zm9v\x07 there"),
            "hi there"
        );
    }

    #[test]
    fn strips_dcs_and_keeps_csi_colour() {
        assert_eq!(
            strip_terminal_escapes("\x1b[31mred\x1b[0m\x1bPq#0\x1b\\x"),
            "\x1b[31mred\x1b[0mx"
        );
    }
}

/// The exit status of a command whose output pipe was closed (128 + SIGPIPE).
const EXIT_BROKEN_PIPE: i32 = 141;

fn main() -> anyhow::Result<()> {
    sandbox::clone_worker::run_if_asked();
    #[cfg(unix)]
    runtime::runtime::volume_vm::boot_if_asked();
    // Not for the other commands: the user's programs start from them.
    let mode = std::env::args().nth(1);
    if matches!(mode.as_deref(), Some("internal-boot-vm" | "__supervise")) {
        nanosb_platform::open_files::raise();
    }

    // Handle internal subprocess commands BEFORE starting the tokio runtime.
    //
    // This is critical on macOS: the TUI uses a multi-threaded tokio runtime,
    // and Hypervisor.framework's hv_vm_create() fails when called from a
    // fork()ed child of a multi-threaded process. By spawning the VM boot
    // subprocess via posix_spawn (std::process::Command) and handling it here
    // — before any threads are created — the child runs in a clean,
    // single-threaded process where hv_vm_create() works correctly.
    #[cfg(unix)]
    if std::env::args().nth(1).as_deref() == Some("internal-boot-vm") {
        sandbox::handle_boot_vm_subprocess();
        // ^ never returns
    }
    // Windows: the WHP driver re-launches this executable as the VM boot
    // subprocess (`nanosb --spec <run dir>\vm-spec.json`).
    #[cfg(windows)]
    if runtime::runtime::is_boot_vm_subprocess() {
        runtime::runtime::handle_boot_vm_subprocess();
    }

    if std::env::args().nth(1).as_deref() == Some(nanosb_volume_sync::client::ARGUMENT) {
        return nanosb_cli::cloud_cli::sync_process();
    }

    if std::env::args().nth(1).as_deref() == Some("__supervise") {
        use clap::Parser;
        let parsed = cli::Cli::parse();
        if let Some(cli::Commands::Supervise {
            sandbox_name,
            config_json,
            extra_mounts_json,
            timeout_secs,
            foreground,
        }) = parsed.command
        {
            // The supervisor pulls the sandbox's image: load the registry
            // trust roots in the background meanwhile.
            runtime::image::warm_registry_roots();
            crate::supervisor::run_supervisor(crate::supervisor::SuperviseArgs {
                sandbox_name: sandbox_name.to_string(),
                config_json,
                extra_mounts_json,
                timeout_secs,
                foreground,
            });
        }
        anyhow::bail!("__supervise requires sandbox_name and config_json arguments");
    }

    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?
        .block_on(cli::run())
}

#[cfg(test)]
mod cli_parse_tests {
    use super::cli::{sandbox_flag_is_used, Cli, Commands};
    use clap::{CommandFactory, Parser};

    /// Every argument that names a sandbox is a [`SandboxName`], whatever it is
    /// called, and refuses text that is no name. A new one that is not is found by
    /// what its help says.
    #[test]
    fn every_sandbox_argument_takes_only_a_name() {
        let is_name = |arg: &clap::Arg| {
            use super::cli::{ExistingName, SandboxName};
            let id = arg.get_value_parser().type_id();
            id == clap::builder::ValueParser::from(clap::value_parser!(SandboxName)).type_id()
                || id
                    == clap::builder::ValueParser::from(clap::value_parser!(ExistingName)).type_id()
        };
        let mut seen = 0;
        let cli = Cli::command();
        for command in std::iter::once(&cli).chain(cli.get_subcommands()) {
            for arg in command.get_arguments() {
                let line = |text: &str| {
                    let mut line = vec!["nanosb".to_string()];
                    if command.get_name() != cli.get_name() {
                        line.push(command.get_name().into());
                    }
                    line.extend(arg.get_long().map(|l| format!("--{l}")));
                    line.push(text.into());
                    line
                };
                let at = line("").join(" ");
                if !is_name(arg) {
                    let help = arg.get_help().map(|h| h.to_string()).unwrap_or_default();
                    let help = help.to_lowercase();
                    let says = ["sandbox name", "named sandbox", "name for the sandbox"];
                    let named = arg.get_id().as_str().contains("sandbox")
                        || says.iter().any(|s| help.contains(s));
                    assert!(!named, "{at}: {help}");
                    continue;
                }
                seen += 1;
                let refused = |text: &str| match Cli::try_parse_from(line(text)) {
                    Err(e) => e.kind() == clap::error::ErrorKind::ValueValidation,
                    Ok(_) => false,
                };
                assert!(!refused("My Box"), "{at}");
                for text in ["", " ", ".", "..", "../x", "a/b", r"a\b", "/x", "c:x"] {
                    assert!(refused(text), "{at} {text:?}");
                }
            }
        }
        assert_eq!(seen, 14);
    }

    /// `rm box --sandbox other` named two and removed the first.
    #[test]
    fn a_sandbox_flag_that_would_be_ignored_is_refused() {
        let refused = |line: &str| {
            let args = || line.split(' ').map(String::from);
            let matches = Cli::command().try_get_matches_from(args()).unwrap();
            sandbox_flag_is_used(&matches, args()).is_err()
        };
        for line in [
            "nanosb rm box --sandbox other",
            "nanosb stop box --sandbox=other",
            "nanosb --sandbox other rm box",
            "nanosb --sandbox other restart box",
            "nanosb ps --sandbox other",
        ] {
            assert!(refused(line), "{line}");
        }
        for line in [
            "nanosb rm box",
            "nanosb restart box",
            "nanosb --sandbox other",
            "nanosb apply --sandbox other",
            "nanosb --sandbox other apply",
            "nanosb exec box prog --sandbox other",
        ] {
            assert!(!refused(line), "{line}");
        }
    }

    #[test]
    fn a_run_that_failed_in_the_guest_has_the_exit_code_of_that() {
        let state = |phase: &str, code: i32| {
            let state = serde_json::json!({
                "sandbox_name": "b", "state": "error", "pid": null, "exit_code": code,
                "started_at": "t", "config_hash": "h",
                "failure": {"phase": phase, "reason": "why"},
            });
            super::cli::failed_run_code(&serde_json::from_value(state).unwrap())
        };
        assert_eq!(state("guest", 127), Some(127));
        assert_eq!((state("image", -1), state("guest", -1)), (None, None));
    }

    #[test]
    fn lifecycle_commands_parse() {
        let cli = Cli::try_parse_from(["nanosb", "pause", "box"]).unwrap();
        assert!(matches!(cli.command, Some(Commands::Pause { sandbox }) if &*sandbox == "box"));

        let cli = Cli::try_parse_from(["nanosb", "resume", "box"]).unwrap();
        assert!(matches!(cli.command, Some(Commands::Resume { sandbox }) if &*sandbox == "box"));

        let cli = Cli::try_parse_from(["nanosb", "restart", "box"]).unwrap();
        assert!(
            matches!(cli.command, Some(Commands::Restart { sandbox, .. }) if &*sandbox == "box")
        );

        assert!(Cli::try_parse_from(["nanosb", "pause"]).is_err());
        assert!(Cli::try_parse_from(["nanosb", "resume"]).is_err());
    }
}
