//! Extract KERNEL_BUNDLE and the load/entry addresses from the official
//! x86_64 Linux libkrunfw.so (ELF) named by KRUNFW_SO. No external crates.
use std::{env, fs, path::PathBuf};

fn u16_at(d: &[u8], o: usize) -> usize { u16::from_le_bytes(d[o..o + 2].try_into().unwrap()) as usize }
fn u32_at(d: &[u8], o: usize) -> u64 { u32::from_le_bytes(d[o..o + 4].try_into().unwrap()) as u64 }
fn u64_at(d: &[u8], o: usize) -> u64 { u64::from_le_bytes(d[o..o + 8].try_into().unwrap()) }

fn main() {
    println!("cargo:rerun-if-env-changed=KRUNFW_SO");
    let so = env::var("KRUNFW_SO").expect("set KRUNFW_SO to libkrunfw.so.6.x.y (x86_64 Linux release)");
    println!("cargo:rerun-if-changed={so}");
    let d = fs::read(&so).unwrap();
    assert_eq!(&d[..4], b"\x7fELF", "not an ELF file");
    let (phoff, phentsize, phnum) = (u64_at(&d, 0x20) as usize, u16_at(&d, 0x36), u16_at(&d, 0x38));
    let (shoff, shentsize, shnum) = (u64_at(&d, 0x28) as usize, u16_at(&d, 0x3a), u16_at(&d, 0x3c));
    let vaddr_to_off = |va: u64| -> usize {
        for i in 0..phnum {
            let p = phoff + i * phentsize;
            if u32_at(&d, p) != 1 { continue; } // PT_LOAD
            let (off, vaddr, filesz) = (u64_at(&d, p + 8), u64_at(&d, p + 0x10), u64_at(&d, p + 0x20));
            if va >= vaddr && va < vaddr + filesz { return (va - vaddr + off) as usize; }
        }
        panic!("vaddr {va:#x} not in a PT_LOAD segment");
    };
    // Find .dynsym (SHT_DYNSYM = 11) and its string table.
    let mut syms = Vec::new();
    for i in 0..shnum {
        let s = shoff + i * shentsize;
        if u32_at(&d, s + 4) != 11 { continue; }
        let (off, size, link, entsize) = (u64_at(&d, s + 0x18) as usize, u64_at(&d, s + 0x20) as usize, u32_at(&d, s + 0x28) as usize, u64_at(&d, s + 0x38) as usize);
        let strsec = shoff + link * shentsize;
        let stroff = u64_at(&d, strsec + 0x18) as usize;
        for j in 0..size / entsize {
            let e = off + j * entsize;
            let name_off = stroff + u32_at(&d, e) as usize;
            let end = d[name_off..].iter().position(|&b| b == 0).unwrap();
            let name = String::from_utf8_lossy(&d[name_off..name_off + end]).to_string();
            syms.push((name, u64_at(&d, e + 8), u64_at(&d, e + 16)));
        }
    }
    let find = |n: &str| syms.iter().find(|s| s.0 == n).unwrap_or_else(|| panic!("symbol {n} not found")).clone();
    let (_, bundle_va, bundle_sz) = find("KERNEL_BUNDLE");
    let (_, fn_va, fn_sz) = find("krunfw_get_kernel");
    // bin2cbundle.py: krunfw_get_kernel stores three constants, in order
    // load_addr, entry_addr, size, each as `mov qword [rax], imm32` (48 c7 00 imm32).
    let f = vaddr_to_off(fn_va);
    let code = &d[f..f + fn_sz as usize];
    let mut imms = Vec::new();
    for k in 0..code.len().saturating_sub(6) {
        if code[k] == 0x48 && code[k + 1] == 0xc7 && code[k + 2] == 0x00 {
            imms.push(u32_at(code, k + 3));
        }
    }
    assert!(imms.len() >= 3, "could not find load/entry/size immediates: {imms:x?}");
    let (load, entry, size) = (imms[0], imms[1], imms[2] as usize);
    assert_eq!(size as u64, bundle_sz - 1, "size immediate does not match sizeof(KERNEL_BUNDLE)-1");
    let b = vaddr_to_off(bundle_va);
    let out = PathBuf::from(env::var("OUT_DIR").unwrap());
    fs::write(out.join("kernel.bin"), &d[b..b + size]).unwrap();
    fs::write(out.join("consts.rs"), format!(
        "pub const LOAD_ADDR: u64 = {load:#x};\npub const ENTRY_ADDR: u64 = {entry:#x};\npub const KERNEL_SIZE: usize = {size:#x};\n")).unwrap();
    println!("cargo:warning=krunfw-shim: load={load:#x} entry={entry:#x} size={size:#x} from {so}");
}
