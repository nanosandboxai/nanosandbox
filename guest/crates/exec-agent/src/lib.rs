//! Pieces of the exec-agent with their own unit tests. All but `patches` and
//! `tree` (the guest's file system) are platform-independent.

pub mod docker_plan;
#[cfg(target_os = "linux")]
pub mod fs_ids;
pub mod guest_user;
pub mod ksensor_object;
#[cfg(target_os = "linux")]
pub mod patches;
#[cfg(target_os = "linux")]
pub mod tree;
pub mod workload_user;

/// Whether a test that needs root can run. Without root it says so, or fails
/// when `NANOSB_REQUIRE_ROOT_TESTS` is set (CI's root run).
#[cfg(target_os = "linux")]
#[doc(hidden)]
pub fn root_test(name: &str) -> bool {
    if unsafe { libc::geteuid() } == 0 {
        return true;
    }
    assert!(
        std::env::var_os("NANOSB_REQUIRE_ROOT_TESTS").is_none(),
        "{name} must run as root here"
    );
    // Past the test harness's capture, so a skip is seen.
    let line = format!("\nSKIPPED {name}: needs root\n");
    unsafe { libc::write(2, line.as_ptr().cast(), line.len()) };
    false
}
