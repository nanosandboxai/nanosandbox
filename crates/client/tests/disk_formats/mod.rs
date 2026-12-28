//! A raw disk image as other formats, for the live tests of disk volumes.

use std::path::Path;

/// A flat VMDK that names the raw image.
#[allow(dead_code)] // Not each suite needs both.
pub fn raw_to_vmdk(raw: &Path, out: &Path) {
    let sectors = std::fs::metadata(raw).unwrap().len() / 512;
    let text = format!(
        "# Disk DescriptorFile\nversion=1\nCID=fffffffe\nparentCID=ffffffff\n\
         createType=\"monolithicFlat\"\n\nRW {sectors} FLAT \"{}\" 0\n",
        raw.display()
    );
    std::fs::write(out, text).unwrap();
}

/// Write `raw` as a qcow2 (version 2, 64 KiB clusters) image at `out`,
/// allocating only the clusters that hold data. Enough for a test fixture;
/// no qemu-img on the test machine.
pub fn raw_to_qcow2(raw: &Path, out: &Path) {
    use std::io::{Seek, SeekFrom, Write};
    const CB: u32 = 16;
    const CS: u64 = 1 << CB;
    let data = std::fs::read(raw).unwrap();
    let size = data.len() as u64;
    let clusters = size.div_ceil(CS);
    let per_l2 = CS / 8;
    let n_l2 = clusters.div_ceil(per_l2);
    let used: Vec<u64> = (0..clusters)
        .filter(|c| {
            let s = (c * CS) as usize;
            let e = ((c + 1) * CS).min(size) as usize;
            data[s..e].iter().any(|b| *b != 0)
        })
        .collect();
    // Layout: header, refcount table, refcount block, L1, L2s, data.
    let (rt, rb, l1) = (CS, 2 * CS, 3 * CS);
    let l2_at = |i: u64| (4 + i) * CS;
    let first_data = 4 + n_l2;
    let total = first_data + used.len() as u64;
    assert!(total <= CS / 2, "fixture too large for one refcount block");
    let mut f = std::fs::File::create(out).unwrap();
    let mut h = Vec::new();
    h.extend(0x5146_49fbu32.to_be_bytes());
    h.extend(2u32.to_be_bytes());
    h.extend(0u64.to_be_bytes()); // backing file offset
    h.extend(0u32.to_be_bytes()); // backing file size
    h.extend(CB.to_be_bytes());
    h.extend(size.to_be_bytes());
    h.extend(0u32.to_be_bytes()); // crypt method
    h.extend((n_l2 as u32).to_be_bytes());
    h.extend(l1.to_be_bytes());
    h.extend(rt.to_be_bytes());
    h.extend(1u32.to_be_bytes()); // refcount table clusters
    h.extend(0u32.to_be_bytes()); // snapshots
    h.extend(0u64.to_be_bytes());
    f.write_all(&h).unwrap();
    let copied = 1u64 << 63;
    f.seek(SeekFrom::Start(rt)).unwrap();
    f.write_all(&rb.to_be_bytes()).unwrap();
    f.seek(SeekFrom::Start(rb)).unwrap();
    for _ in 0..total {
        f.write_all(&1u16.to_be_bytes()).unwrap();
    }
    f.seek(SeekFrom::Start(l1)).unwrap();
    for i in 0..n_l2 {
        f.write_all(&(l2_at(i) | copied).to_be_bytes()).unwrap();
    }
    for (n, c) in used.iter().enumerate() {
        let at = (first_data + n as u64) * CS;
        f.seek(SeekFrom::Start(l2_at(c / per_l2) + (c % per_l2) * 8))
            .unwrap();
        f.write_all(&(at | copied).to_be_bytes()).unwrap();
        f.seek(SeekFrom::Start(at)).unwrap();
        let s = (c * CS) as usize;
        let mut cluster = data[s..((c + 1) * CS).min(size) as usize].to_vec();
        cluster.resize(CS as usize, 0);
        f.write_all(&cluster).unwrap();
    }
    f.set_len(total * CS).unwrap();
}
