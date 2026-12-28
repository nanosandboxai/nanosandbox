//! The images of a live suite are pulled before its sandboxes start, with a few tries:
//! a registry's hiccup is not what the suite tests. (A file of its own, like `hub.rs`.)

use std::collections::BTreeMap;
use std::fmt::Display;
use std::sync::Mutex;
use std::time::Duration;

/// Pull `image` with `pull`, once in this process and at most three times. When none
/// does it, this and every later call fails with what the registry said.
pub fn pull_once<E: Display>(image: &str, pull: impl FnMut(&str) -> Result<(), E>) {
    static DONE: Mutex<BTreeMap<String, Result<(), String>>> = Mutex::new(BTreeMap::new());
    // Who comes meanwhile waits for it.
    let mut done = DONE.lock().unwrap_or_else(|e| e.into_inner());
    let had = done
        .entry(image.to_string())
        .or_insert_with(|| tries(image, Duration::from_secs(5), pull));
    let had = had.clone();
    drop(done);
    if let Err(said) = had {
        panic!("{image} can't be pulled:\n{said}");
    }
}

fn tries<E: Display>(
    image: &str,
    pause: Duration,
    mut pull: impl FnMut(&str) -> Result<(), E>,
) -> Result<(), String> {
    let mut said = Vec::new();
    for n in 1..=3 {
        match pull(image) {
            Ok(()) => return Ok(()),
            Err(e) => said.push(format!("{n}. {e}")),
        }
        // Seen in CI also when the next one does it: the product tries again itself.
        eprintln!("{}", warning(image, &said[said.len() - 1]));
        if n < 3 {
            std::thread::sleep(pause * n);
        }
    }
    Err(said.join("\n"))
}

/// A line of its own that GitHub Actions shows as a warning of the run.
fn warning(image: &str, said: &str) -> String {
    let said = format!("pull {image}: {said}").replace('%', "%25");
    let said = said.replace('\r', "%0D").replace('\n', "%0A");
    format!("\n::warning title=An image needed another pull::{said}")
}

#[test]
fn a_failed_pull_is_one_line_that_ci_shows() {
    let line = "\n::warning title=An image needed another pull::pull i: 1. 5%25%0Aof it";
    assert_eq!(warning("i", "1. 5%\nof it"), line);
}

#[test]
fn a_pull_gets_three_tries_and_says_why_none_did_it() {
    let failing = |times: u32| {
        let mut n = 0;
        let got = tries("i", Duration::ZERO, |_| {
            n += 1;
            if n > times {
                return Ok(());
            }
            Err(format!("no {n}"))
        });
        (got, n)
    };
    assert_eq!(failing(0), (Ok(()), 1));
    assert_eq!(failing(2), (Ok(()), 3));
    let all = "1. no 1\n2. no 2\n3. no 3".to_string();
    assert_eq!(failing(9), (Err(all), 3));
}
