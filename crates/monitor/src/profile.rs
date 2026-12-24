//! Per-agent behaviour baseline (design §9.4).
//!
//! A profile is the set of executables, destination domains, written path
//! prefixes and listening ports an agent type was seen using in runs the
//! operator chose (`nanosb activity learn`). Detection then reports anything
//! outside it as a low-severity `baseline.first_seen` finding.
//!
//! Profiles are host-level (`~/.nanosandbox/monitor/profiles/<agent>.json`),
//! never stored in a sandbox directory, and only change on an explicit learn.
//! No statistical model in v1.

use crate::event::StoredEvent;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeSet;
use std::io;
use std::path::{Path, PathBuf};

/// Components kept from a written path: `/home/developer/project/...`.
const PREFIX_DEPTH: usize = 3;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Profile {
    pub agent: String,
    #[serde(default)]
    pub executables: BTreeSet<String>,
    #[serde(default)]
    pub domains: BTreeSet<String>,
    #[serde(default)]
    pub write_prefixes: BTreeSet<String>,
    #[serde(default)]
    pub listen_ports: BTreeSet<u64>,
    /// Runs learned from (`sandbox:epoch`), for the record.
    #[serde(default)]
    pub learned_from: BTreeSet<String>,
}

fn s<'a>(ev: &'a StoredEvent, k: &str) -> Option<&'a str> {
    ev.fields.get(k)?.as_str()
}

fn executable(ev: &StoredEvent) -> Option<String> {
    if !matches!(ev.kind.as_str(), "exec.request" | "proc.exec") {
        return None;
    }
    let first = ev.fields.get("argv")?.as_array()?.first()?.as_str()?;
    let base = first.rsplit('/').next().unwrap_or(first);
    (!base.is_empty()).then(|| base.to_owned())
}

fn domain(ev: &StoredEvent) -> Option<String> {
    if ev.kind != "net.flow.open" {
        return None;
    }
    // Names only: raw IPs are the raw-IP rule's concern, and churn.
    s(ev, "name")
        .or_else(|| s(ev, "sni"))
        .map(|d| d.to_ascii_lowercase())
}

fn write_prefix(ev: &StoredEvent) -> Option<String> {
    let k = ev.kind.as_str();
    if !(k.starts_with("fs.") || k == "exec.fs") {
        return None;
    }
    let op = s(ev, "op").unwrap_or_else(|| k.rsplit('.').next().unwrap_or(""));
    let writes = matches!(
        op,
        "write" | "create" | "mkdir" | "rename" | "unlink" | "rmdir" | "setattr"
    ) || ev.fields.get("written") == Some(&Value::Bool(true));
    if !writes {
        return None;
    }
    let path = s(ev, "path")?;
    let parts: Vec<&str> = path
        .split('/')
        .filter(|p| !p.is_empty())
        .take(PREFIX_DEPTH)
        .collect();
    Some(format!("/{}", parts.join("/")))
}

fn listen_port(ev: &StoredEvent) -> Option<u64> {
    (ev.kind == "net.listen")
        .then(|| ev.fields.get("src_port")?.as_u64())
        .flatten()
}

impl Profile {
    pub fn new(agent: &str) -> Self {
        Self {
            agent: agent.to_owned(),
            ..Self::default()
        }
    }

    /// Adds everything these events used.
    pub fn learn<'a>(&mut self, events: impl IntoIterator<Item = &'a StoredEvent>) {
        for ev in events {
            if let Some(x) = executable(ev) {
                self.executables.insert(x);
            }
            if let Some(d) = domain(ev) {
                self.domains.insert(d);
            }
            if let Some(p) = write_prefix(ev) {
                self.write_prefixes.insert(p);
            }
            if let Some(p) = listen_port(ev) {
                self.listen_ports.insert(p);
            }
        }
    }

    /// `<monitor_dir>/profiles/<agent>.json`; `None` for an unusable agent name.
    pub fn path(monitor_dir: &Path, agent: &str) -> Option<PathBuf> {
        let ok = !agent.is_empty()
            && agent.len() <= 64
            && agent
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
        ok.then(|| monitor_dir.join("profiles").join(format!("{agent}.json")))
    }

    /// `Ok(None)` when no profile was learned for this agent yet.
    pub fn load(path: &Path) -> io::Result<Option<Self>> {
        match std::fs::read(path) {
            Ok(b) => serde_json::from_slice(&b)
                .map(Some)
                .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// Atomic write (temp file + rename), 0600.
    pub fn save(&self, path: &Path) -> io::Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let tmp = path.with_extension("json.tmp");
        let mut o = std::fs::OpenOptions::new();
        o.create(true).write(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            o.mode(0o600);
        }
        let mut f = o.open(&tmp)?;
        io::Write::write_all(
            &mut f,
            &serde_json::to_vec_pretty(self).map_err(io::Error::other)?,
        )?;
        f.sync_all()?;
        std::fs::rename(tmp, path)
    }
}

/// What a run has already reported as new, so each item is reported once.
#[derive(Default)]
pub struct Novelty {
    seen: BTreeSet<(&'static str, String)>,
}

impl Novelty {
    /// Items of `ev` outside `profile`, each reported once per run.
    pub fn check(&mut self, profile: &Profile, ev: &StoredEvent) -> Vec<(&'static str, String)> {
        let mut out = Vec::new();
        let mut add = |what: &'static str, item: String, known: bool| {
            if !known && self.seen.insert((what, item.clone())) {
                out.push((what, item));
            }
        };
        if let Some(x) = executable(ev) {
            let known = profile.executables.contains(&x);
            add("executable", x, known);
        }
        if let Some(d) = domain(ev) {
            let known = profile.domains.contains(&d);
            add("domain", d, known);
        }
        if let Some(p) = write_prefix(ev) {
            let known = profile.write_prefixes.contains(&p);
            add("write path", p, known);
        }
        if let Some(p) = listen_port(ev) {
            let known = profile.listen_ports.contains(&p);
            add("listening port", p.to_string(), known);
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn ev(seq: u64, kind: &str, fields: Value) -> StoredEvent {
        let mut v = json!({"v":1,"seq":seq,"ep":"e","ts":"2026-12-21T00:00:00.000Z",
            "src":"exec","kind":kind,"origin":"host","prev":"00"});
        v.as_object_mut()
            .unwrap()
            .extend(fields.as_object().unwrap().clone());
        serde_json::from_value(v).unwrap()
    }

    #[test]
    fn learn_then_flag_only_what_is_new_once() {
        let learned = vec![
            ev(1, "exec.request", json!({"argv":["/usr/bin/git","status"]})),
            ev(
                2,
                "net.flow.open",
                json!({"name":"registry.npmjs.org","dst_ip":"1.1.1.1"}),
            ),
            ev(
                3,
                "exec.fs",
                json!({"op":"write","path":"/home/developer/app/src/a.rs"}),
            ),
        ];
        let mut p = Profile::new("opencode");
        p.learn(&learned);
        assert!(p.executables.contains("git"));
        assert!(p.write_prefixes.contains("/home/developer/app"));

        let run = [
            ev(1, "exec.request", json!({"argv":["git","push"]})),
            ev(2, "exec.request", json!({"argv":["/usr/bin/nc","-e","sh"]})),
            ev(3, "exec.request", json!({"argv":["nc"]})),
            ev(4, "net.flow.open", json!({"name":"paste.example.com"})),
            ev(
                5,
                "exec.fs",
                json!({"op":"write","path":"/home/developer/.ssh/authorized_keys"}),
            ),
        ];
        let mut n = Novelty::default();
        let found: Vec<_> = run.iter().flat_map(|e| n.check(&p, e)).collect();
        assert_eq!(
            found,
            [
                ("executable", "nc".to_string()),
                ("domain", "paste.example.com".to_string()),
                ("write path", "/home/developer/.ssh".to_string()),
            ]
        );
    }

    #[test]
    fn save_load_roundtrip_and_path_rules() {
        let d = tempfile::tempdir().unwrap();
        assert!(Profile::path(d.path(), "../x").is_none());
        let path = Profile::path(d.path(), "claude").unwrap();
        assert!(Profile::load(&path).unwrap().is_none());
        let mut p = Profile::new("claude");
        p.listen_ports.insert(3000);
        p.save(&path).unwrap();
        assert_eq!(Profile::load(&path).unwrap(), Some(p));
    }
}
