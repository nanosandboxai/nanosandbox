//! Teaches the redactor the secrets a sandbox was given in files: staged agent
//! config and agent login state (design §8.3, "wider secret seeding").
//!
//! Only values under a sensitive-looking name are taken, through the same
//! filter the environment uses ([`Redactor::add_env`]): pointers, paths and
//! URLs are skipped. Symlinks are never followed (a state directory may hold a
//! link into the host), and reading is bounded in depth, file count and size.

use crate::Redactor;
use serde_json::Value;
use std::path::Path;

const MAX_DEPTH: usize = 6;
const MAX_FILES: usize = 1000;
const MAX_FILE_BYTES: u64 = 256 * 1024;

/// What a seeding pass did. Counts only; never values.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct SeedStats {
    pub files_read: usize,
    pub secrets_added: usize,
    pub files_skipped: usize,
}

/// Seeds `redactor` from every readable file under `dir`. A missing directory
/// seeds nothing.
pub fn seed_from_dir(redactor: &Redactor, dir: &Path) -> SeedStats {
    let mut stats = SeedStats::default();
    walk(redactor, dir, 0, &mut stats);
    stats
}

fn walk(r: &Redactor, dir: &Path, depth: usize, stats: &mut SeedStats) {
    if depth > MAX_DEPTH {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for e in entries.flatten() {
        if stats.files_read + stats.files_skipped >= MAX_FILES {
            return;
        }
        // `file_type` on the entry does not follow symlinks.
        let Ok(ft) = e.file_type() else { continue };
        if ft.is_symlink() {
            stats.files_skipped += 1;
        } else if ft.is_dir() {
            walk(r, &e.path(), depth + 1, stats);
        } else if ft.is_file() {
            seed_file(r, &e.path(), stats);
        }
    }
}

fn seed_file(r: &Redactor, path: &Path, stats: &mut SeedStats) {
    let too_big = std::fs::symlink_metadata(path).map_or(true, |m| m.len() > MAX_FILE_BYTES);
    let Some(text) = (!too_big)
        .then(|| std::fs::read(path).ok())
        .flatten()
        .and_then(|b| String::from_utf8(b).ok())
    else {
        stats.files_skipped += 1;
        return;
    };
    stats.files_read += 1;
    let mut add = |name: &str, value: &str| {
        if r.add_env(name, value).is_some() {
            stats.secrets_added += 1;
        }
    };
    match serde_json::from_str::<Value>(&text) {
        Ok(v) => json_values(&v, None, &mut add),
        Err(_) => {
            for line in text.lines() {
                if let Some((k, v)) = key_value(line) {
                    add(k, v);
                }
            }
        }
    }
}

/// Every string value with the name of the key it sits under.
fn json_values(v: &Value, key: Option<&str>, add: &mut impl FnMut(&str, &str)) {
    match v {
        Value::String(s) => {
            if let Some(k) = key {
                add(k, s);
            }
        }
        Value::Array(a) => a.iter().for_each(|x| json_values(x, key, add)),
        Value::Object(m) => m.iter().for_each(|(k, x)| json_values(x, Some(k), add)),
        _ => {}
    }
}

/// `KEY=VALUE`, `export KEY=VALUE`, `key: value`, `key = "value"`.
fn key_value(line: &str) -> Option<(&str, &str)> {
    let line = line.trim();
    if line.starts_with('#') || line.starts_with("//") {
        return None;
    }
    let line = line.strip_prefix("export ").unwrap_or(line);
    let (k, v) = line
        .split_once('=')
        .or_else(|| line.split_once(':'))
        .map(|(k, v)| (k.trim(), v.trim()))?;
    let k = k.trim_matches(['"', '\'']);
    let v = v.trim_end_matches(',').trim().trim_matches(['"', '\'']);
    (!k.is_empty() && !k.contains(char::is_whitespace) && !v.is_empty()).then_some((k, v))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn redacts(r: &Redactor, s: &str) -> bool {
        !r.redact_str(&format!("x {s} y")).contains(s)
    }

    #[test]
    fn seeds_json_env_and_yaml_style_files() {
        let d = tempfile::tempdir().unwrap();
        let state = d.path().join("state/.claude");
        std::fs::create_dir_all(&state).unwrap();
        std::fs::write(
            state.join(".credentials.json"),
            r#"{"claudeAiOauth":{"accessToken":"oat-AAAA1111BBBB2222","refreshToken":"ort-CCCC3333DDDD4444","expiresAt":1767225600}}"#,
        )
        .unwrap();
        std::fs::write(
            d.path().join("agent.env"),
            "export OPENAI_API_KEY=sk-test-EEEE5555FFFF\nPATH=/usr/bin\n",
        )
        .unwrap();
        std::fs::write(d.path().join("config.yml"), "provider: openrouter\napi_key: 'or-GGGG6666HHHH7777'\nbase_url: https://example.com/v1\n").unwrap();

        let r = Redactor::with_random_key();
        let s = seed_from_dir(&r, d.path());
        assert_eq!(s.files_read, 3);
        assert_eq!(s.secrets_added, 4, "{s:?}");
        for secret in [
            "oat-AAAA1111BBBB2222",
            "ort-CCCC3333DDDD4444",
            "sk-test-EEEE5555FFFF",
            "or-GGGG6666HHHH7777",
        ] {
            assert!(redacts(&r, secret), "{secret} was not learned");
        }
        // Non-secrets stay readable.
        assert!(r.redact_str("openrouter /usr/bin").contains("openrouter"));
    }

    #[cfg(unix)]
    #[test]
    fn symlinks_and_large_files_are_not_read() {
        let d = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(
            outside.path().join("host.env"),
            "HOST_TOKEN=host-IIII8888JJJJ9999\n",
        )
        .unwrap();
        std::os::unix::fs::symlink(outside.path(), d.path().join("link")).unwrap();
        std::fs::write(
            d.path().join("big.env"),
            format!("BIG_TOKEN={}\n", "k".repeat(300 * 1024)),
        )
        .unwrap();
        let r = Redactor::with_random_key();
        let s = seed_from_dir(&r, d.path());
        assert_eq!((s.files_read, s.files_skipped), (0, 2), "{s:?}");
        assert!(!redacts(&r, "host-IIII8888JJJJ9999"));
    }

    #[test]
    fn missing_directory_seeds_nothing() {
        let r = Redactor::with_random_key();
        assert_eq!(
            seed_from_dir(&r, Path::new("/nonexistent/x")),
            SeedStats::default()
        );
    }
}
