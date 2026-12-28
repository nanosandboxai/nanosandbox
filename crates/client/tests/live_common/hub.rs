//! Where the live tests get Docker Hub's images from. (A file of its own: suites of
//! other crates take it with `#[path]`.)

/// `image`, from the registry `NANOSB_TEST_HUB` names (CI: `mirror.gcr.io`, a copy of
/// Docker Hub) when it is one of Docker Hub: that one refuses an address after 100
/// pulls in 6 hours, and the test machines share theirs. Unset, or an image of another
/// registry: as it is.
pub fn hub(image: &str) -> String {
    let mirror = std::env::var("NANOSB_TEST_HUB").unwrap_or_default();
    from(&mirror, image)
}

fn from(mirror: &str, image: &str) -> String {
    let rest = image.strip_prefix("docker.io/").unwrap_or(image);
    let other = match rest.split_once('/') {
        Some((first, _)) => first.contains(['.', ':']) || first == "localhost",
        None => false,
    };
    if mirror.is_empty() || other {
        return image.to_string();
    }
    let library = if rest.contains('/') { "" } else { "library/" };
    format!("{mirror}/{library}{rest}")
}

#[test]
fn only_docker_hubs_images_come_from_the_mirror() {
    for (image, want) in [
        ("alpine", "m.example/library/alpine"),
        ("registry:2", "m.example/library/registry:2"),
        ("library/alpine:latest", "m.example/library/alpine:latest"),
        ("docker.io/alpine/git:latest", "m.example/alpine/git:latest"),
        ("ghcr.io/a/b:1", "ghcr.io/a/b:1"),
        ("localhost/a", "localhost/a"),
        ("localhost:5050/a", "localhost:5050/a"),
    ] {
        assert_eq!(from("m.example", image), want);
        assert_eq!(from("m.example", want), want, "twice");
        assert_eq!(from("", image), image);
    }
}
