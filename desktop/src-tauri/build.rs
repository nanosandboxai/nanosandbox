fn main() {
    // The in-app updater's public key (`updater.pub`, written by `tauri
    // signer generate`): embedded as NSB_UPDATER_PUBKEY when present, so a
    // build without it has updates off (`updater::PUBKEY`).
    embed("updater.pub", "NSB_UPDATER_PUBKEY");
    // Add-ons (`addon.rs`): the key their manifests are signed with, and the
    // lowest `release` taken. Without the key the app takes no add-ons.
    embed("addon.pub", "NSB_ADDON_PUBKEY");
    embed("addon.min", "NSB_ADDON_MIN");
    // A test key makes a trial build (Settings → About says so): never from
    // CI, and an optimized one only when it is asked for by name.
    println!("cargo:rerun-if-env-changed=NSB_ADDON_TEST_PUBKEY");
    println!("cargo:rerun-if-env-changed=NSB_TRIAL_BUILD");
    let set = |name: &str| std::env::var_os(name).is_some();
    let release = std::env::var("PROFILE").is_ok_and(|p| p == "release");
    if set("NSB_ADDON_TEST_PUBKEY") && (set("CI") || release && !set("NSB_TRIAL_BUILD")) {
        panic!(
            "NSB_ADDON_TEST_PUBKEY is for development builds, or a trial with NSB_TRIAL_BUILD=1"
        );
    }
    tauri_build::build()
}

/// The trimmed text of `file`, if there is any, as the build variable `name`.
fn embed(file: &str, name: &str) {
    println!("cargo:rerun-if-changed={file}");
    if let Ok(text) = std::fs::read_to_string(file) {
        let text = text.trim();
        if !text.is_empty() {
            println!("cargo:rustc-env={name}={text}");
        }
    }
}
