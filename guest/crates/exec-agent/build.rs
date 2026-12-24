//! Builds the eBPF kernel sensor (`../ksensor-ebpf`) for the guest arch and
//! puts the object at `$OUT_DIR/ksensor-ebpf.o`, which `src/ksensor_object.rs`
//! embeds (design docs/plans/2026-12-21-ebpf-kernel-sensor-design.md §4.2).
//!
//! - Linux targets: `rustup run <toolchain> cargo build --release --target
//!   bpfel-unknown-none -Z build-std=core` with `bpf_target_arch` set to the
//!   target's arch (the syscall table and register layout differ). Needs the
//!   nightly pinned in `../ksensor-ebpf/rust-toolchain.toml` with `rust-src`
//!   and `bpf-linker` on PATH (`scripts/ci/install-ksensor-ebpf-toolchain.sh`).
//! - Any other target (the macOS host running `cargo test`): an empty
//!   object; the sensor only runs in a Linux guest.
//!
//! Env: `KSENSOR_EBPF_TOOLCHAIN` overrides the toolchain name (e.g.
//! `nightly` when that one is the same build); `KSENSOR_EBPF_OBJECT` uses a
//! prebuilt object instead of building one.

use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
};

fn main() {
    let out = PathBuf::from(env::var_os("OUT_DIR").expect("OUT_DIR"));
    let obj = out.join("ksensor-ebpf.o");
    let here = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let ebpf = here.join("../ksensor-ebpf");
    let common = here.join("../ksensor-common");
    for p in [
        ebpf.join("src"),
        ebpf.join("Cargo.toml"),
        ebpf.join("Cargo.lock"),
        ebpf.join("rust-toolchain.toml"),
        common.join("src"),
        common.join("Cargo.toml"),
    ] {
        println!("cargo:rerun-if-changed={}", p.display());
    }
    println!("cargo:rerun-if-env-changed=KSENSOR_EBPF_TOOLCHAIN");
    println!("cargo:rerun-if-env-changed=KSENSOR_EBPF_OBJECT");

    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("linux") {
        fs::write(&obj, []).expect("write empty object");
        return;
    }
    if let Some(prebuilt) = env::var_os("KSENSOR_EBPF_OBJECT") {
        fs::copy(&prebuilt, &obj).unwrap_or_else(|e| {
            panic!(
                "KSENSOR_EBPF_OBJECT={}: {e}",
                Path::new(&prebuilt).display()
            )
        });
        return;
    }

    let arch = env::var("CARGO_CFG_TARGET_ARCH").expect("CARGO_CFG_TARGET_ARCH");
    if arch != "x86_64" && arch != "aarch64" {
        panic!("the kernel sensor supports x86_64 and aarch64 guests, not {arch}");
    }
    let toolchain = env::var("KSENSOR_EBPF_TOOLCHAIN").unwrap_or_else(|_| pinned(&ebpf));
    let target_dir = out.join("ksensor-ebpf-target");
    let rustflags = [
        format!("--cfg=bpf_target_arch=\"{arch}\""),
        "-Cdebuginfo=2".into(),
        "-Clink-arg=--btf".into(),
        "-Dwarnings".into(),
    ]
    .join("\x1f");

    // The toolchain's own cargo and rustc by path: `rustup run` alone still
    // lets a toolchain directory earlier on PATH supply `rustc`.
    let cargo = which(&toolchain, "cargo");
    let rustc = which(&toolchain, "rustc");
    let mut cmd = Command::new(&cargo);
    cmd.args(["build", "--release", "--locked"])
        .args(["--target", "bpfel-unknown-none", "-Z", "build-std=core"])
        .arg("--manifest-path")
        .arg(ebpf.join("Cargo.toml"))
        .arg("--target-dir")
        .arg(&target_dir)
        .env("CARGO_ENCODED_RUSTFLAGS", rustflags)
        .env("RUSTUP_TOOLCHAIN", &toolchain)
        .env("RUSTC", &rustc);
    // The outer build's settings are for the guest agent, not for BPF.
    for k in [
        "RUSTC_WRAPPER",
        "RUSTC_WORKSPACE_WRAPPER",
        "RUSTFLAGS",
        "CARGO_TARGET_DIR",
        "CARGO_BUILD_TARGET",
        "CARGO_BUILD_RUSTFLAGS",
        "CARGO_MAKEFLAGS",
        "CARGO_LLVM_COV",
        "LLVM_PROFILE_FILE",
        "CARGO_LLVM_COV_TARGET_DIR",
    ] {
        cmd.env_remove(k);
    }
    let status = cmd
        .status()
        .unwrap_or_else(|e| panic!("cannot run {}: {e}; {HINT}", cargo.display()));
    if !status.success() {
        panic!("building the eBPF sensor (toolchain {toolchain}) failed; {HINT}");
    }
    let built = target_dir.join("bpfel-unknown-none/release/ksensor-ebpf");
    fs::copy(&built, &obj).unwrap_or_else(|e| panic!("{}: {e}", built.display()));
}

const HINT: &str = "it needs the nightly of guest/crates/ksensor-ebpf/rust-toolchain.toml with \
rust-src and bpf-linker (scripts/ci/install-ksensor-ebpf-toolchain.sh), or \
KSENSOR_EBPF_TOOLCHAIN / KSENSOR_EBPF_OBJECT";

/// Path of `tool` in rustup toolchain `toolchain`.
fn which(toolchain: &str, tool: &str) -> PathBuf {
    let out = Command::new("rustup")
        .args(["which", "--toolchain", toolchain, tool])
        .output()
        .unwrap_or_else(|e| panic!("cannot run `rustup which`: {e}; {HINT}"));
    if !out.status.success() {
        panic!(
            "toolchain {toolchain} has no {tool} ({}); {HINT}",
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    PathBuf::from(String::from_utf8_lossy(&out.stdout).trim())
}

/// The toolchain named in `ksensor-ebpf/rust-toolchain.toml`.
fn pinned(ebpf: &Path) -> String {
    let f = ebpf.join("rust-toolchain.toml");
    let text = fs::read_to_string(&f).unwrap_or_else(|e| panic!("{}: {e}", f.display()));
    text.lines()
        .find_map(|l| {
            let v = l.trim().strip_prefix("channel")?.trim().strip_prefix('=')?;
            Some(v.trim().trim_matches('"').to_string())
        })
        .unwrap_or_else(|| panic!("{}: no channel", f.display()))
}
