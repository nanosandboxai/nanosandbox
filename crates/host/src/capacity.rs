//! Host capacity detection and admission control.
//!
//! One implementation shared by the CLI, the TUI, the supervisor spawn path,
//! and the headless `nanosb capacity` command. Admission is enabled by default
//! with budgets auto-derived from the host; every budget can be overridden via
//! environment, and enforcement can be disabled with `NANOSB_ADMISSION=off`.

use crate::supervisor::sandboxes_root;

/// Detected host resources. Every field is best-effort.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct HostCapacity {
    pub cpu_count: usize,
    pub memory_total_bytes: Option<u64>,
    pub memory_available_bytes: Option<u64>,
    pub disk_free_bytes: Option<u64>,
}

impl HostCapacity {
    pub fn detect() -> Self {
        Self {
            cpu_count: std::thread::available_parallelism()
                .map(|n| n.get())
                .unwrap_or(0),
            memory_total_bytes: nanosb_platform::sys::total_memory_bytes(),
            memory_available_bytes: nanosb_platform::sys::available_memory_bytes(),
            disk_free_bytes: nanosb_platform::sys::disk_free_bytes(&nanosb_home()),
        }
    }
}

/// Admission budgets. `None` means "not enforced for this dimension".
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HostBudget {
    pub enabled: bool,
    pub max_vms: Option<usize>,
    pub memory_mb: Option<u64>,
    pub cpus: Option<u32>,
    pub disk_min_free_mb: Option<u64>,
    pub sandbox_disk_mb: Option<u64>,
}

impl HostBudget {
    /// Read `NANOSB_MAX_VMS` / `NANOSB_MEMORY_BUDGET_MB` / `NANOSB_CPU_BUDGET` /
    /// `NANOSB_DISK_BUDGET_MB`, falling back to auto-derived budgets. Set
    /// `NANOSB_ADMISSION=off` to disable enforcement entirely.
    pub fn resolve() -> Self {
        let enabled = !matches!(
            std::env::var("NANOSB_ADMISSION")
                .unwrap_or_default()
                .to_ascii_lowercase()
                .as_str(),
            "off" | "0" | "false" | "no"
        );
        let auto = Self::auto(&HostCapacity::detect());
        Self {
            enabled,
            max_vms: env_u64("NANOSB_MAX_VMS")
                .map(|v| v as usize)
                .or(auto.max_vms),
            memory_mb: env_u64("NANOSB_MEMORY_BUDGET_MB").or(auto.memory_mb),
            cpus: env_u64("NANOSB_CPU_BUDGET").map(|v| v as u32).or(auto.cpus),
            disk_min_free_mb: env_u64("NANOSB_DISK_BUDGET_MB").or(auto.disk_min_free_mb),
            sandbox_disk_mb: sandbox_disk_quota_mb(),
        }
    }

    fn auto(cap: &HostCapacity) -> Self {
        let cpus = cap.cpu_count.max(1) as u32;
        let memory_mb = cap.memory_total_bytes.map(|b| b / 1024 / 1024 * 80 / 100);
        Self {
            enabled: true,
            max_vms: Some(cpus as usize * 2),
            memory_mb,
            cpus: Some(cpus * 2),
            disk_min_free_mb: Some(2048),
            sandbox_disk_mb: None,
        }
    }
}

impl Default for HostBudget {
    fn default() -> Self {
        Self {
            enabled: true,
            max_vms: None,
            memory_mb: None,
            cpus: None,
            disk_min_free_mb: None,
            sandbox_disk_mb: None,
        }
    }
}

/// Per-sandbox disk cap from `NANOSB_SANDBOX_DISK_MB` (>0); `None` = unlimited.
pub fn sandbox_disk_quota_mb() -> Option<u64> {
    env_u64("NANOSB_SANDBOX_DISK_MB").filter(|&v| v > 0)
}

/// Resources currently committed to live supervisors.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Usage {
    pub vms: usize,
    pub memory_mb: u64,
    pub cpus: u32,
}

/// Sum the requested cpus/memory of every sandbox whose supervisor is alive,
/// plus fresh reservations that have not yet started.
///
/// Best-effort upper bound (mirrors the containerd shim's guard): stale state
/// directories left by dead supervisors are skipped.
pub fn scan_usage() -> Usage {
    scan_usage_without(None)
}

/// [`scan_usage`] of all but the sandbox `own`, which asks for its own start: its
/// supervisor runs by the time that it asks.
fn scan_usage_without(own: Option<&str>) -> Usage {
    let own = own.map(crate::supervisor::sandbox_dir);
    scan_in(&sandboxes_root(), own.as_deref())
}

fn scan_in(root: &std::path::Path, own: Option<&std::path::Path>) -> Usage {
    // (Where the file system ignores case, its folder may be spelled otherwise.)
    let id = |dir: &std::path::Path| nanosb_platform::fs::path_file_id(dir).ok();
    let own_id = own.and_then(id);
    let mut usage = Usage::default();
    let Ok(entries) = std::fs::read_dir(root) else {
        return usage;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if own_id.is_some() && id(&path) == own_id {
            continue;
        }
        if crate::supervisor::client::SupervisorClient::at(path.clone()).is_running() {
            usage.vms += 1;
            if let Ok(raw) = std::fs::read_to_string(path.join("config.json")) {
                if let Ok(v) = serde_json::from_str::<serde_json::Value>(&raw) {
                    usage.memory_mb += v.get("memory_mb").and_then(|x| x.as_u64()).unwrap_or(0);
                    usage.cpus += v.get("cpus").and_then(|x| x.as_u64()).unwrap_or(0) as u32;
                }
            }
        } else if let Some((mb, cpus)) = fresh_reservation(&path) {
            usage.vms += 1;
            usage.memory_mb += mb;
            usage.cpus += cpus;
        }
    }
    usage
}

const RESERVATION_FILE: &str = ".reserving";
const RESERVATION_TTL: std::time::Duration = std::time::Duration::from_secs(120);

fn reservation_path(name: &str) -> std::path::PathBuf {
    crate::supervisor::sandbox_dir(name).join(RESERVATION_FILE)
}

fn fresh_reservation(dir: &std::path::Path) -> Option<(u64, u32)> {
    let path = dir.join(RESERVATION_FILE);
    let modified = std::fs::metadata(&path).ok()?.modified().ok()?;
    if modified.elapsed().ok()? > RESERVATION_TTL {
        return None;
    }
    let raw = std::fs::read_to_string(&path).ok()?;
    let mut parts = raw.split_whitespace();
    let mb = parts.next()?.parse().ok()?;
    let cpus = parts.next()?.parse().ok()?;
    Some((mb, cpus))
}

fn lock_admission() -> Option<std::fs::File> {
    lock_admission_in(&nanosb_home())
}

/// Take `<home>/admission.lock`, creating `home` if it is missing (a fresh
/// `$NANOSB_HOME`), so admission never runs unlocked for want of the dir.
fn lock_admission_in(home: &std::path::Path) -> Option<std::fs::File> {
    crate::lock::lock_exclusive(&home.join("admission.lock")).ok()
}

/// Admit `name` and atomically record a short-lived reservation so concurrent
/// spawns cannot both pass the same budget check. The reservation is cleared by
/// [`release_reservation`] on failure or expires after [`RESERVATION_TTL`].
pub fn reserve(name: &str, need_mb: u64, need_cpus: u32) -> Result<(), AdmissionError> {
    let budget = HostBudget::resolve();
    if !budget.enabled {
        return Ok(());
    }
    let _guard = lock_admission();
    check_disk(&budget, &HostCapacity::detect())?;
    admit(&budget, scan_usage_without(Some(name)), need_mb, need_cpus)?;
    let path = reservation_path(name);
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = std::fs::write(&path, format!("{need_mb} {need_cpus}"));
    Ok(())
}

/// Drop a reservation created by [`reserve`] (e.g. when the spawn fails).
pub fn release_reservation(name: &str) {
    let _ = std::fs::remove_file(reservation_path(name));
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AdmissionError {
    VmCapReached { current: usize, max: usize },
    MemoryBudget { need_mb: u64, available_mb: u64 },
    CpuBudget { need: u32, available: u32 },
    DiskLow { free_mb: u64, min_free_mb: u64 },
}

impl std::fmt::Display for AdmissionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::VmCapReached { current, max } => write!(
                f,
                "sandbox VM cap reached ({current}/{max} running); free a sandbox or raise NANOSB_MAX_VMS"
            ),
            Self::MemoryBudget {
                need_mb,
                available_mb,
            } => write!(
                f,
                "host memory budget exceeded (need {need_mb} MiB, {available_mb} MiB available); \
                 free memory or raise NANOSB_MEMORY_BUDGET_MB"
            ),
            Self::CpuBudget { need, available } => write!(
                f,
                "host CPU budget exceeded (need {need}, {available} available); raise NANOSB_CPU_BUDGET"
            ),
            Self::DiskLow {
                free_mb,
                min_free_mb,
            } => write!(
                f,
                "host disk too full ({free_mb} MiB free, need at least {min_free_mb} MiB); free disk space"
            ),
        }
    }
}

impl std::error::Error for AdmissionError {}

/// Whether one more sandbox needing `need_mb` MiB and `need_cpus` fits.
pub fn admit(
    budget: &HostBudget,
    usage: Usage,
    need_mb: u64,
    need_cpus: u32,
) -> Result<(), AdmissionError> {
    if !budget.enabled {
        return Ok(());
    }
    if let Some(max) = budget.max_vms {
        if usage.vms + 1 > max {
            return Err(AdmissionError::VmCapReached {
                current: usage.vms,
                max,
            });
        }
    }
    if let Some(budget_mb) = budget.memory_mb {
        let available_mb = budget_mb.saturating_sub(usage.memory_mb);
        if need_mb > available_mb {
            return Err(AdmissionError::MemoryBudget {
                need_mb,
                available_mb,
            });
        }
    }
    if let Some(budget_cpus) = budget.cpus {
        let available = budget_cpus.saturating_sub(usage.cpus);
        if need_cpus > available {
            return Err(AdmissionError::CpuBudget {
                need: need_cpus,
                available,
            });
        }
    }
    Ok(())
}

/// Disk-headroom guard, independent of per-sandbox reservations.
pub fn check_disk(budget: &HostBudget, cap: &HostCapacity) -> Result<(), AdmissionError> {
    if !budget.enabled {
        return Ok(());
    }
    if let (Some(min), Some(free)) = (budget.disk_min_free_mb, cap.disk_free_bytes) {
        let free_mb = free / 1024 / 1024;
        if free_mb < min {
            return Err(AdmissionError::DiskLow {
                free_mb,
                min_free_mb: min,
            });
        }
    }
    Ok(())
}

/// Resolve the budget, scan the usage of the other sandboxes, and admit the new
/// sandbox `name`. This is the single entry point every spawn path should call.
pub fn check_admission(name: &str, need_mb: u64, need_cpus: u32) -> Result<(), AdmissionError> {
    let budget = HostBudget::resolve();
    if !budget.enabled {
        return Ok(());
    }
    check_disk(&budget, &HostCapacity::detect())?;
    admit(&budget, scan_usage_without(Some(name)), need_mb, need_cpus)
}

/// Format a byte count compactly: `512B`, `2K`, `820M`, `16G`.
pub fn format_bytes(bytes: u64) -> String {
    const KIB: u64 = 1024;
    const MIB: u64 = KIB * 1024;
    const GIB: u64 = MIB * 1024;
    const TIB: u64 = GIB * 1024;
    fn large(v: f64, unit: &str) -> String {
        if v < 10.0 {
            format!("{v:.1}{unit}")
        } else {
            format!("{v:.0}{unit}")
        }
    }
    if bytes >= TIB {
        large(bytes as f64 / TIB as f64, "T")
    } else if bytes >= GIB {
        large(bytes as f64 / GIB as f64, "G")
    } else if bytes >= MIB {
        format!("{:.0}M", bytes as f64 / MIB as f64)
    } else if bytes >= KIB {
        format!("{:.0}K", bytes as f64 / KIB as f64)
    } else {
        format!("{bytes}B")
    }
}

fn env_u64(key: &str) -> Option<u64> {
    std::env::var(key).ok().and_then(|v| v.parse().ok())
}

fn nanosb_home() -> std::path::PathBuf {
    nanosb_platform::sys::nanosb_home()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn budget(max_vms: usize, memory_mb: u64, cpus: u32) -> HostBudget {
        HostBudget {
            enabled: true,
            max_vms: Some(max_vms),
            memory_mb: Some(memory_mb),
            cpus: Some(cpus),
            disk_min_free_mb: None,
            sandbox_disk_mb: None,
        }
    }

    #[test]
    fn admits_within_budget() {
        assert!(admit(&budget(4, 8192, 8), Usage::default(), 4096, 2).is_ok());
    }

    /// A sandbox asks for its start when its supervisor runs, and has reserved
    /// before: neither counts against itself.
    #[test]
    fn a_sandbox_does_not_count_itself() {
        let tmp = tempfile::tempdir().unwrap();
        for (name, memory) in [("own", 1000), ("other", 500)] {
            let dir = tmp.path().join(name);
            std::fs::create_dir(&dir).unwrap();
            // This process stands for the supervisor.
            let state = serde_json::json!({
                "sandbox_name": name, "state": "starting", "pid": null, "exit_code": null,
                "started_at": "t", "config_hash": "h", "supervisor_pid": std::process::id(),
            });
            std::fs::write(dir.join("state.json"), state.to_string()).unwrap();
            let config = format!(r#"{{"memory_mb":{memory},"cpus":1}}"#);
            std::fs::write(dir.join("config.json"), config).unwrap();
        }
        let reserved = tmp.path().join("reserved");
        std::fs::create_dir(&reserved).unwrap();
        std::fs::write(reserved.join(RESERVATION_FILE), "20 3").unwrap();
        let usage = |own: Option<&str>| {
            let used = scan_in(tmp.path(), own.map(|n| tmp.path().join(n)).as_deref());
            (used.vms, used.memory_mb, used.cpus)
        };
        assert_eq!(usage(None), (3, 1520, 5));
        assert_eq!(usage(Some("own")), (2, 520, 4));
        assert_eq!(usage(Some("reserved")), (2, 1500, 2));
        assert_eq!(usage(Some("new")), (3, 1520, 5));
    }

    #[test]
    fn rejects_vm_cap() {
        let u = Usage {
            vms: 2,
            ..Default::default()
        };
        assert_eq!(
            admit(&budget(2, 8192, 8), u, 1024, 1),
            Err(AdmissionError::VmCapReached { current: 2, max: 2 })
        );
    }

    #[test]
    fn rejects_memory_overcommit() {
        let u = Usage {
            memory_mb: 6000,
            ..Default::default()
        };
        assert_eq!(
            admit(&budget(8, 8192, 8), u, 3000, 1),
            Err(AdmissionError::MemoryBudget {
                need_mb: 3000,
                available_mb: 2192
            })
        );
    }

    #[test]
    fn rejects_cpu_overcommit() {
        let u = Usage {
            cpus: 7,
            ..Default::default()
        };
        assert_eq!(
            admit(&budget(8, 8192, 8), u, 512, 2),
            Err(AdmissionError::CpuBudget {
                need: 2,
                available: 1
            })
        );
    }

    #[test]
    fn disabled_admits_anything() {
        let mut b = budget(0, 0, 0);
        b.enabled = false;
        assert!(admit(
            &b,
            Usage {
                vms: 99,
                memory_mb: 10_000,
                cpus: 99
            },
            10_000,
            64
        )
        .is_ok());
    }

    #[test]
    fn disk_headroom_enforced() {
        let cap = HostCapacity {
            disk_free_bytes: Some(1024 * 1024 * 512),
            ..Default::default()
        };
        let b = HostBudget {
            disk_min_free_mb: Some(2048),
            ..Default::default()
        };
        assert_eq!(
            check_disk(&b, &cap),
            Err(AdmissionError::DiskLow {
                free_mb: 512,
                min_free_mb: 2048
            })
        );
    }

    #[test]
    fn format_bytes_units() {
        assert_eq!(format_bytes(0), "0B");
        assert_eq!(format_bytes(512), "512B");
        assert_eq!(format_bytes(2048), "2K");
        assert_eq!(format_bytes(1024 * 1024), "1M");
        assert_eq!(format_bytes(1024 * 1024 * 1024), "1.0G");
        assert_eq!(format_bytes(16 * 1024 * 1024 * 1024), "16G");
        assert_eq!(format_bytes(120 * 1024 * 1024 * 1024), "120G");
        assert_eq!(format_bytes(1024_u64.pow(4)), "1.0T");
    }

    #[test]
    fn detect_does_not_panic() {
        // `detect` reads `NANOSB_HOME` (disk headroom).
        let _g = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let cap = HostCapacity::detect();
        assert!(cap.cpu_count >= 1 || cfg!(not(any(target_os = "macos", target_os = "linux"))));
    }

    /// The crate-wide lock for tests that set or read process-global env
    /// (`NANOSB_HOME`, the admission knobs): `resolve` and `detect` read
    /// `NANOSB_HOME`, which other modules' tests set.
    use crate::GUEST_BIN_ENV_LOCK as ENV_LOCK;

    #[test]
    fn resolve_reads_env_overrides() {
        let _g = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        std::env::set_var("NANOSB_ADMISSION", "off");
        std::env::set_var("NANOSB_MAX_VMS", "3");
        std::env::set_var("NANOSB_MEMORY_BUDGET_MB", "4096");
        std::env::set_var("NANOSB_CPU_BUDGET", "5");
        std::env::set_var("NANOSB_SANDBOX_DISK_MB", "512");
        let b = HostBudget::resolve();
        std::env::remove_var("NANOSB_ADMISSION");
        std::env::remove_var("NANOSB_MAX_VMS");
        std::env::remove_var("NANOSB_MEMORY_BUDGET_MB");
        std::env::remove_var("NANOSB_CPU_BUDGET");
        std::env::remove_var("NANOSB_SANDBOX_DISK_MB");
        assert!(!b.enabled);
        assert_eq!(b.max_vms, Some(3));
        assert_eq!(b.memory_mb, Some(4096));
        assert_eq!(b.cpus, Some(5));
        assert_eq!(b.sandbox_disk_mb, Some(512));
    }

    #[test]
    fn admission_lock_creates_a_fresh_home() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("fresh").join(".nanosandbox");
        assert!(!home.exists());
        let held = lock_admission_in(&home);
        assert!(held.is_some(), "admission must be locked on a fresh home");
        assert!(home.join("admission.lock").exists());
    }

    #[test]
    fn fresh_reservation_parses() {
        let dir = std::env::temp_dir().join(format!(
            "nsb-cap-resv-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(fresh_reservation(&dir), None);
        std::fs::write(dir.join(RESERVATION_FILE), "2048 2").unwrap();
        assert_eq!(fresh_reservation(&dir), Some((2048, 2)));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
