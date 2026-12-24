fn main() {
    // The in-app updater's public key (`updater.pub`, written by `tauri
    // signer generate`): embedded as NSB_UPDATER_PUBKEY when present, so a
    // build without it has updates off (`updater::PUBKEY`).
    println!("cargo:rerun-if-changed=updater.pub");
    if let Ok(key) = std::fs::read_to_string("updater.pub") {
        let key = key.trim();
        if !key.is_empty() {
            println!("cargo:rustc-env=NSB_UPDATER_PUBKEY={key}");
        }
    }
    tauri_build::build()
}
