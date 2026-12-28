//! The catalogs of `registries/models` as they are embedded, compressed by
//! `build.rs`.

use std::io::Read;

pub(crate) fn models() -> String {
    text(include_bytes!(concat!(env!("OUT_DIR"), "/models.json.z")))
}

pub(crate) fn provider_catalog() -> String {
    text(include_bytes!(concat!(
        env!("OUT_DIR"),
        "/provider-catalog.json.z"
    )))
}

fn text(compressed: &[u8]) -> String {
    let mut text = String::new();
    flate2::read::ZlibDecoder::new(compressed)
        .read_to_string(&mut text)
        .expect("build.rs compressed it");
    text
}

#[cfg(test)]
mod tests {
    #[test]
    fn what_is_embedded_is_the_file() {
        let file = |name: &str| {
            let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../../../registries/models/");
            std::fs::read_to_string(format!("{dir}{name}")).unwrap()
        };
        assert_eq!(super::models(), file("models.json"));
        assert_eq!(super::provider_catalog(), file("provider-catalog.json"));
    }
}
