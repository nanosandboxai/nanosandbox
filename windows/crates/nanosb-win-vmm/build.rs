//! `NANOSB_LIVE_VM=1` at build time un-ignores the tests that boot a VM
//! (`cfg(nanosb_live)`); they also need `NANOSB_DEPS_DIR` and
//! `NANOSB_ROOT_IMAGE` at run time (see tests/live.rs).
fn main() {
    println!("cargo::rustc-check-cfg=cfg(nanosb_live)");
    println!("cargo::rerun-if-env-changed=NANOSB_LIVE_VM");
    if std::env::var("NANOSB_LIVE_VM").as_deref() == Ok("1") {
        println!("cargo::rustc-cfg=nanosb_live");
    }
}
