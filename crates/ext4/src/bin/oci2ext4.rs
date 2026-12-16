//! `oci2ext4`: build an ext4 image from OCI layer tarballs, or dump manifests.
//!
//! ```text
//! oci2ext4 --size <bytes[K|M|G|T]> --out <img.ext4> [--inodes N] [--spool-dir DIR] <layer>...
//! oci2ext4 manifest --image <img.ext4> [--keep-lost-found]
//! oci2ext4 manifest [--spool-dir DIR] <layer>...
//! ```
//!
//! Layers are applied in the order given; each may be a plain, gzip or zstd tar.

use std::io::Write;
use std::path::PathBuf;
use std::process::ExitCode;

use nanosb_ext4::{build_image, manifest, ImageOptions, MergedTree};

const USAGE: &str = "usage:
  oci2ext4 --size <bytes[K|M|G|T]> --out <img.ext4> [--inodes N] [--spool-dir DIR] <layer>...
  oci2ext4 manifest --image <img.ext4> [--keep-lost-found]
  oci2ext4 manifest [--spool-dir DIR] <layer>...";

fn parse_size(s: &str) -> Option<u64> {
    let (num, mul) = match s.as_bytes().last()? {
        b'K' | b'k' => (&s[..s.len() - 1], 1u64 << 10),
        b'M' | b'm' => (&s[..s.len() - 1], 1 << 20),
        b'G' | b'g' => (&s[..s.len() - 1], 1 << 30),
        b'T' | b't' => (&s[..s.len() - 1], 1 << 40),
        _ => (s, 1),
    };
    num.parse::<u64>().ok()?.checked_mul(mul)
}

#[derive(Default)]
struct Args {
    manifest: bool,
    size: Option<u64>,
    out: Option<PathBuf>,
    image: Option<PathBuf>,
    inodes: Option<u32>,
    spool_dir: Option<PathBuf>,
    keep_lost_found: bool,
    layers: Vec<PathBuf>,
}

fn parse_args() -> Result<Args, String> {
    let mut a = Args::default();
    let mut it = std::env::args_os().skip(1).peekable();
    if it.peek().map(|s| s == "manifest").unwrap_or(false) {
        a.manifest = true;
        it.next();
    }
    while let Some(arg) = it.next() {
        let mut val = |name: &str| {
            it.next()
                .ok_or_else(|| format!("{name} needs a value"))
                .map(|v| v.to_string_lossy().into_owned())
        };
        match arg.to_str() {
            Some("--size") => {
                let v = val("--size")?;
                a.size = Some(parse_size(&v).ok_or_else(|| format!("bad size {v:?}"))?);
            }
            Some("--out") => a.out = Some(val("--out")?.into()),
            Some("--image") => a.image = Some(val("--image")?.into()),
            Some("--inodes") => {
                let v = val("--inodes")?;
                a.inodes = Some(v.parse().map_err(|_| format!("bad inode count {v:?}"))?);
            }
            Some("--spool-dir") => a.spool_dir = Some(val("--spool-dir")?.into()),
            Some("--keep-lost-found") => a.keep_lost_found = true,
            Some("-h" | "--help") => return Err(String::new()),
            Some(s) if s.starts_with("--") => return Err(format!("unknown option {s}")),
            _ => a.layers.push(arg.into()),
        }
    }
    Ok(a)
}

fn run(a: Args) -> Result<(), Box<dyn std::error::Error>> {
    let stdout = std::io::stdout();
    let mut out = std::io::BufWriter::new(stdout.lock());
    if a.manifest {
        let mut entries = if let Some(img) = &a.image {
            manifest::image_manifest(img, !a.keep_lost_found)?
        } else {
            if a.layers.is_empty() {
                return Err("manifest needs --image or layers".into());
            }
            MergedTree::from_layer_files(&a.layers, a.spool_dir.as_deref())?.manifest()?
        };
        manifest::write_manifest(&mut entries, &mut out)?;
        out.flush()?;
        return Ok(());
    }
    let size = a.size.ok_or("--size is required")?;
    let path = a.out.ok_or("--out is required")?;
    if a.layers.is_empty() {
        return Err("no layers given".into());
    }
    let mut opts = ImageOptions::new(size);
    opts.inodes = a.inodes;
    let stats = build_image(&a.layers, &path, opts, a.spool_dir.as_deref())?;
    eprintln!(
        "{}: {} blocks ({} free), {} inodes ({} free)",
        path.display(),
        stats.blocks_count,
        stats.free_blocks,
        stats.inodes_count,
        stats.free_inodes
    );
    Ok(())
}

fn main() -> ExitCode {
    let args = match parse_args() {
        Ok(a) => a,
        Err(e) => {
            if !e.is_empty() {
                eprintln!("oci2ext4: {e}");
            }
            eprintln!("{USAGE}");
            return ExitCode::from(2);
        }
    };
    match run(args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("oci2ext4: {e}");
            ExitCode::FAILURE
        }
    }
}
