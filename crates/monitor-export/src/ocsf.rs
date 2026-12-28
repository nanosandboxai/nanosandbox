//! Maps activity events to OCSF. Class ids and attribute names follow the
//! published 1.10.0 schema; the tests check every event kind against a copy.
//!
//! A field without an OCSF home, or with an unexpected type, is kept in
//! `unmapped`, so the mapping never loses data.

use nanosb_monitor::{kind, Origin, StoredEvent};
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;

pub const OCSF_VERSION: &str = "1.10.0";

pub struct OcsfContext<'a> {
    pub sandbox: &'a str,
    pub labels: &'a BTreeMap<String, String>,
}

const PROCESS: u32 = 1007;
const FILE: u32 = 1001;
const FINDING: u32 = 2004;
const NETWORK: u32 = 4001;
const HTTP: u32 = 4002;
const DNS: u32 = 4003;
const API: u32 = 6003;
const LIFECYCLE: u32 = 6002;
const BASE: u32 = 0;

const OTHER: u32 = 99;

/// Event fields not yet placed in an OCSF attribute.
struct Fields(Map<String, Value>);

impl Fields {
    fn take(&mut self, key: &str, ok: impl Fn(&Value) -> bool) -> Option<Value> {
        if self.0.get(key).is_some_and(ok) {
            self.0.remove(key)
        } else {
            None
        }
    }
    fn int(&mut self, key: &str) -> Option<Value> {
        self.take(key, |v| v.is_i64() || v.is_u64())
    }
    fn text(&mut self, key: &str) -> Option<String> {
        match self.take(key, |v| v.as_str().is_some_and(|s| !s.is_empty()))? {
            Value::String(s) => Some(s),
            _ => None,
        }
    }
    /// The value as text, leaving the field in place.
    fn peek(&self, key: &str) -> Option<&str> {
        self.0.get(key).and_then(Value::as_str)
    }
}

fn set(obj: &mut Map<String, Value>, key: &str, v: Option<impl Into<Value>>) {
    if let Some(v) = v {
        obj.insert(key.to_owned(), v.into());
    }
}

fn base_name(path: &str) -> &str {
    path.rsplit('/').find(|p| !p.is_empty()).unwrap_or(path)
}

fn file_object(path: &str, type_id: u32) -> Value {
    json!({"name": base_name(path), "path": path, "type_id": type_id})
}

/// OCSF class of an event kind.
pub fn class_uid(k: &str) -> u32 {
    match k {
        kind::PROC_CONNECT | kind::NET_FLOW_OPEN | kind::NET_FLOW_CLOSE | kind::NET_LISTEN => {
            NETWORK
        }
        kind::NET_HTTP => HTTP,
        kind::NET_DNS | kind::NET_DNS_FOREIGN => DNS,
        kind::EXEC_STARTED | kind::EXEC_EXIT => PROCESS,
        kind::EXEC_REQUEST | kind::EXEC_SESSION_OPEN | kind::EXEC_SESSION_CLOSE => API,
        kind::EXEC_FS => FILE,
        kind::DETECT_FINDING => FINDING,
        kind::SENSOR_START | kind::SENSOR_STOP | kind::SENSOR_RESTART => LIFECYCLE,
        _ if k.starts_with("proc.") => PROCESS,
        _ if k.starts_with("fs.") => FILE,
        _ => BASE,
    }
}

pub fn to_ocsf(ev: &StoredEvent, ctx: &OcsfContext<'_>) -> Value {
    let class = class_uid(&ev.kind);
    let uid = format!("{}:{}:{}", ctx.sandbox, ev.ep, ev.seq);
    let mut f = Fields(ev.fields.clone());
    let mut o = Map::new();
    let mut severity = 1; // informational
    let me = json!({"name": ctx.sandbox, "uid": ctx.sandbox});

    let activity = match class {
        PROCESS => process(&ev.kind, &uid, &mut f, &mut o),
        FILE => file(&ev.kind, &mut f, &mut o),
        NETWORK => network(&ev.kind, me, &mut f, &mut o),
        HTTP => http(me, &mut f, &mut o),
        DNS => dns(me, &mut f, &mut o),
        API => {
            o.insert("src_endpoint".into(), json!({"name": "host"}));
            o.insert("api".into(), json!({"operation": ev.kind}));
            o.insert("actor".into(), json!({"app_name": "nanosandbox"}));
            match ev.kind.as_str() {
                kind::EXEC_SESSION_CLOSE => 4,
                _ => 1,
            }
        }
        FINDING => {
            severity = match f.peek("severity") {
                Some("low") => 2,
                Some("medium") => 3,
                Some("high") => 4,
                Some("critical") => 5,
                _ => 1,
            };
            let mut info = Map::from_iter([("uid".to_owned(), Value::from(uid.as_str()))]);
            set(&mut info, "title", f.text("summary"));
            if let Some(rule) = f.text("rule") {
                info.insert("analytic".into(), json!({"uid": rule, "type_id": 1}));
            }
            o.insert("finding_info".into(), info.into());
            1
        }
        LIFECYCLE => {
            o.insert("app".into(), json!({"name": "nanosandbox monitor"}));
            match ev.kind.as_str() {
                kind::SENSOR_START => 3,
                kind::SENSOR_STOP => 4,
                _ => 5,
            }
        }
        _ => OTHER,
    };

    if activity == OTHER {
        o.insert("activity_name".into(), ev.kind.clone().into());
    }
    let category = match class {
        BASE => 0,
        c => c / 1000,
    };
    let labels: Vec<String> = ctx.labels.iter().map(|(k, v)| format!("{k}={v}")).collect();
    for (k, v) in [
        ("activity_id", json!(activity)),
        ("category_uid", json!(category)),
        ("class_uid", json!(class)),
        (
            "type_uid",
            json!(u64::from(class) * 100 + u64::from(activity)),
        ),
        ("severity_id", json!(severity)),
        ("time", json!(ev.ts.timestamp_millis())),
        ("message", json!(ev.kind)),
        // type 6 = virtual machine
        (
            "device",
            json!({"type_id": 6, "name": ctx.sandbox, "uid": ctx.sandbox}),
        ),
        (
            "metadata",
            json!({
                "version": OCSF_VERSION,
                "profiles": ["host"],
                "product": {
                    "name": "nanosandbox",
                    "vendor_name": "nanosandbox",
                    "version": env!("CARGO_PKG_VERSION"),
                },
                "uid": uid,
                "sequence": ev.seq,
                "event_code": ev.kind,
                "log_name": "activity",
                "labels": labels,
            }),
        ),
    ] {
        o.insert(k.into(), v);
    }
    // Who asserted the facts matters to a detection, and has no OCSF attribute.
    f.0.insert("nanosb_origin".into(), json!(ev.origin));
    f.0.insert("nanosb_source".into(), json!(ev.src));
    debug_assert!(matches!(ev.origin, Origin::Host | Origin::Guest));
    o.insert("unmapped".into(), f.0.into());
    o.into()
}

fn process(k: &str, uid: &str, f: &mut Fields, o: &mut Map<String, Value>) -> u32 {
    let mut p = Map::new();
    set(&mut p, "pid", f.int("pid"));
    if p.is_empty() {
        p.insert("uid".into(), uid.into());
    }
    if let Some(argv) = f.0.get("argv").and_then(Value::as_array) {
        // Joined for reading; the exact argument list stays in `unmapped`.
        let words: Vec<&str> = argv.iter().filter_map(Value::as_str).collect();
        p.insert("cmd_line".into(), words.join(" ").into());
    }
    if let Some(exe) = f.text("exe") {
        p.insert("name".into(), base_name(&exe).into());
        p.insert("file".into(), file_object(&exe, 1));
    }
    set(&mut p, "working_directory", f.text("cwd"));
    let user = f.int("uid").map(|u| json!({"uid": u.to_string()}));
    set(&mut p, "user", user.clone());
    o.insert("process".into(), p.into());

    let mut actor = Map::from_iter([("app_name".to_owned(), json!("nanosandbox"))]);
    set(
        &mut actor,
        "process",
        f.int("ppid").map(|v| json!({"pid": v})),
    );
    set(&mut actor, "user", user);
    o.insert("actor".into(), actor.into());

    match k {
        kind::PROC_EXEC | kind::EXEC_STARTED => 1,
        kind::PROC_EXIT | kind::EXEC_EXIT => {
            set(o, "exit_code", f.int("code"));
            2
        }
        _ => OTHER,
    }
}

fn file(k: &str, f: &mut Fields, o: &mut Map<String, Value>) -> u32 {
    let op = if k == kind::EXEC_FS {
        f.peek("op").unwrap_or_default().to_owned()
    } else {
        k.rsplit('.').next().unwrap_or_default().to_owned()
    };
    let type_id = match op.as_str() {
        "mkdir" | "rmdir" => 2,
        "symlink" => 7,
        _ => 0,
    };
    let path = f.text("path").unwrap_or_else(|| "unknown".into());
    o.insert("file".into(), file_object(&path, type_id));

    let mut actor = Map::from_iter([("app_name".to_owned(), json!("nanosandbox"))]);
    set(
        &mut actor,
        "process",
        f.int("pid").map(|v| json!({"pid": v})),
    );
    set(
        &mut actor,
        "user",
        f.int("uid").map(|u| json!({"uid": u.to_string()})),
    );
    o.insert("actor".into(), actor.into());

    match op.as_str() {
        "create" | "mkdir" | "symlink" | "link" => 1,
        "read" => 2,
        "write" => 3,
        "release" if f.0.get("written") == Some(&Value::Bool(true)) => 3,
        "unlink" | "rmdir" | "remove" => 4,
        "rename" => 5,
        "setattr" => 6,
        "open" => 14,
        _ => OTHER,
    }
}

fn endpoint(ip: Option<String>, port: Option<Value>, name: Option<String>) -> Option<Value> {
    let mut e = Map::new();
    set(&mut e, "ip", ip);
    set(&mut e, "hostname", name);
    if e.is_empty() {
        return None; // a port alone does not identify an endpoint
    }
    set(&mut e, "port", port);
    Some(e.into())
}

fn network(k: &str, me: Value, f: &mut Fields, o: &mut Map<String, Value>) -> u32 {
    let mut src = me;
    if let (Some(p), Some(s)) = (f.int("src_port"), src.as_object_mut()) {
        s.insert("port".into(), p);
    }
    o.insert("src_endpoint".into(), src);
    if f.peek("dst_ip").is_some() || f.peek("name").is_some() {
        let dst = endpoint(f.text("dst_ip"), f.int("dst_port"), f.text("name"));
        set(o, "dst_endpoint", dst);
    }
    let mut conn = Map::new();
    // 1 = inbound, 2 = outbound
    let dir = if k == kind::NET_LISTEN { 1 } else { 2 };
    conn.insert("direction_id".into(), dir.into());
    set(&mut conn, "protocol_name", f.text("proto"));
    o.insert("connection_info".into(), conn.into());
    let mut traffic = Map::new();
    set(&mut traffic, "bytes_out", f.int("bytes_tx"));
    set(&mut traffic, "bytes_in", f.int("bytes_rx"));
    if !traffic.is_empty() {
        o.insert("traffic".into(), traffic.into());
    }
    match k {
        kind::NET_FLOW_CLOSE => 2,
        kind::NET_LISTEN => 7,
        _ => 1,
    }
}

fn http(me: Value, f: &mut Fields, o: &mut Map<String, Value>) -> u32 {
    o.insert("src_endpoint".into(), me);
    let method = f.text("method");
    let id = match method.as_deref() {
        Some("CONNECT") => 1,
        Some("DELETE") => 2,
        Some("GET") => 3,
        Some("HEAD") => 4,
        Some("OPTIONS") => 5,
        Some("POST") => 6,
        Some("PUT") => 7,
        Some("TRACE") => 8,
        Some("PATCH") => 9,
        _ => OTHER,
    };
    let mut url = Map::new();
    url.insert(
        "path".into(),
        f.text("path").unwrap_or_else(|| "/".into()).into(),
    );
    set(&mut url, "hostname", f.text("host"));
    let mut req = Map::new();
    set(&mut req, "http_method", method);
    req.insert("url".into(), url.into());
    o.insert("http_request".into(), req.into());
    id
}

fn dns(me: Value, f: &mut Fields, o: &mut Map<String, Value>) -> u32 {
    o.insert("src_endpoint".into(), me);
    if let Some(name) = f.text("name") {
        let mut q = Map::from_iter([("hostname".to_owned(), Value::from(name))]);
        set(&mut q, "type", f.text("type"));
        o.insert("query".into(), q.into());
    }
    let all_text = |v: &Value| {
        v.as_array()
            .is_some_and(|a| !a.is_empty() && a.iter().all(Value::is_string))
    };
    if let Some(Value::Array(a)) = f.take("answers", all_text) {
        let a: Vec<Value> = a.into_iter().map(|r| json!({"rdata": r})).collect();
        o.insert("answers".into(), a.into());
    }
    6 // traffic: one event holds both query and response
}

#[cfg(test)]
mod tests {
    use super::*;

    const SCHEMA: &str = include_str!("../tests/fixtures/ocsf-1.10.0.json");

    fn event(k: &str, fields: Value) -> StoredEvent {
        let mut v = json!({"v":1,"seq":7,"ep":"0a1b2c3d","ts":"2026-12-13T10:22:31.482Z",
            "src":"proc","kind":k,"origin":"guest","prev":"00"});
        let m = v.as_object_mut().unwrap();
        m.extend(fields.as_object().unwrap().clone());
        serde_json::from_value(v).unwrap()
    }

    fn map(k: &str, fields: Value) -> Value {
        let labels = BTreeMap::from([("env".to_owned(), "dev".to_owned())]);
        to_ocsf(
            &event(k, fields),
            &OcsfContext {
                sandbox: "box",
                labels: &labels,
            },
        )
    }

    /// Checks an object, and every nested object the fixture knows.
    fn check(schema: &Value, spec: &Value, v: &Value, at: &str) {
        let m = v
            .as_object()
            .unwrap_or_else(|| panic!("{at}: not an object"));
        for r in spec["required"].as_array().unwrap() {
            assert!(m.contains_key(r.as_str().unwrap()), "{at}: missing {r}");
        }
        let any = spec["at_least_one"].as_array().unwrap();
        assert!(
            any.is_empty() || any.iter().any(|a| m.contains_key(a.as_str().unwrap())),
            "{at}: needs one of {any:?}"
        );
        for (k, child) in m {
            let ty = spec["attributes"][k]
                .as_str()
                .unwrap_or_else(|| panic!("{at}: {k} is not an attribute"));
            let at = format!("{at}.{k}");
            match ty {
                "integer_t" | "long_t" | "timestamp_t" | "port_t" => {
                    assert!(child.is_i64() || child.is_u64(), "{at}: not an integer")
                }
                "string_t" | "hostname_t" | "ip_t" | "file_path_t" | "file_name_t"
                | "process_name_t" => {
                    assert!(child.is_string() || child.is_array(), "{at}: not a string")
                }
                _ => {}
            }
            let sub = &schema["objects"][ty];
            if sub.is_object() {
                match child.as_array() {
                    Some(a) => a.iter().for_each(|c| check(schema, sub, c, &at)),
                    None => check(schema, sub, child, &at),
                }
            }
        }
    }

    fn check_event(v: &Value) {
        let schema: Value = serde_json::from_str(SCHEMA).unwrap();
        assert_eq!(schema["version"], OCSF_VERSION);
        let class = &schema["classes"][v["class_uid"].to_string()];
        let name = format!("{} ({})", v["message"], class["name"]);
        check(&schema, class, v, &name);
        assert_eq!(v["category_uid"], class["category_uid"], "{name}");
        assert!(
            class["activity_ids"]
                .as_array()
                .unwrap()
                .contains(&v["activity_id"]),
            "{name}: activity {}",
            v["activity_id"]
        );
    }

    #[test]
    fn every_kind_is_valid_ocsf_empty_full_and_mistyped() {
        let full = json!({"pid":1,"ppid":2,"uid":501,"exe":"/usr/bin/curl","argv":["curl","x y"],
            "cwd":"/w","code":0,"path":"/a/b","op":"write","written":true,"dst_ip":"1.2.3.4",
            "dst_port":443,"src_port":5000,"name":"example.com","proto":"tcp","bytes_tx":1,
            "bytes_rx":2,"method":"GET","host":"h","type":"A","answers":["1.2.3.4"],
            "rule":"r1","summary":"s","severity":"high"});
        // The redactor can turn any value into a placeholder string.
        let odd: Map<String, Value> = full
            .as_object()
            .unwrap()
            .keys()
            .map(|k| (k.clone(), json!({"x": null})))
            .collect();
        for k in kind::ALL {
            for f in [json!({}), full.clone(), Value::Object(odd.clone())] {
                check_event(&map(k, f));
            }
        }
    }

    #[test]
    fn process_launch_keeps_redaction_and_exact_argv() {
        let v = map(
            "proc.exec",
            json!({"pid":733,"exe":"/usr/bin/curl","argv":["curl","[REDACTED:bearer:9f2c1a7e]"]}),
        );
        assert_eq!(v["type_uid"], 100701);
        assert_eq!(v["process"]["cmd_line"], "curl [REDACTED:bearer:9f2c1a7e]");
        assert_eq!(v["unmapped"]["argv"][1], "[REDACTED:bearer:9f2c1a7e]");
        assert_eq!(v["unmapped"]["nanosb_origin"], "guest");
        assert_eq!(v["metadata"]["uid"], "box:0a1b2c3d:7");
        assert_eq!(v["metadata"]["labels"], json!(["env=dev"]));
    }

    #[test]
    fn unknown_fields_are_never_lost() {
        let v = map(
            "fs.open",
            json!({"path":"/x","future":{"a":1},"pid":"[REDACTED:x:0]"}),
        );
        assert_eq!(v["unmapped"]["future"]["a"], 1);
        assert_eq!(v["unmapped"]["pid"], "[REDACTED:x:0]");
    }

    #[test]
    fn finding_severity_is_mapped() {
        let v = map("detect.finding", json!({"severity":"critical","rule":"r"}));
        assert_eq!(
            (&v["severity_id"], &v["class_uid"]),
            (&json!(5), &json!(2004))
        );
    }

    #[test]
    fn lone_dst_port_is_kept() {
        let v = map("net.flow.open", json!({"dst_port":443}));
        assert_eq!(v["unmapped"]["dst_port"], 443);
    }
}
