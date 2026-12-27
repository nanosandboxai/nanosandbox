//! Compresses the catalogs that are embedded in every program that uses this
//! crate (`src/embedded.rs`): as text they were 240 KB of each.

use std::io::Write;
use std::path::Path;

fn main() {
    let catalogs = Path::new("../../../registries/models");
    let out = std::env::var("OUT_DIR").expect("cargo sets it");
    println!("cargo:rerun-if-changed=build.rs");
    for name in ["models.json", "provider-catalog.json"] {
        let from = catalogs.join(name);
        println!("cargo:rerun-if-changed={}", from.display());
        let text = std::fs::read(&from).unwrap_or_else(|e| panic!("{}: {e}", from.display()));
        let mut z = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::best());
        z.write_all(&text).expect("writing to memory");
        let z = z.finish().expect("writing to memory");
        std::fs::write(Path::new(&out).join(format!("{name}.z")), z).expect("writing to OUT_DIR");
    }
}
