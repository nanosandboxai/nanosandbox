//! Every visible `nanosb` command against real WHP microVMs on Windows,
//! through the real `nanosb.exe` (default features, TUI included).
//!
//!   cargo build -p nanosb-cli --bin nanosb --bin nanosb-runtime
//!   cargo test -p nanosb-client --test windows_cli_live -- --ignored --nocapture --test-threads=1
//!
//! The suite runs in its own nanosandbox home (a path with a space and a
//! non-ASCII character). Needs the WHP support files (`NANOSB_DEPS_DIR`), the
//! exec agent (`NANOSB_GUEST_BIN_DIR`), git and internet access. The Docker
//! test uses `NANOSB_TEST_DOCKER_IMAGE`.
//!
//! The global flags that configure sandboxes from a config file (`--project`,
//! `--config`, `--sandbox`, `--cpus`, `--memory`, `--timeout`, `--disk`,
//! `--max-pids`, `--permissions`, `-e`, `--env-file`, `-r`, `--session`) start
//! the TUI; they are covered by `windows_tui_live`.
#![cfg(windows)]
#[path = "live_common/hub.rs"]
mod hub;
use hub::hub;

mod win_cli;

use std::io::{Read, Write};
use std::time::{Duration, Instant};

use win_cli::*;

#[test]
#[ignore = "runs nanosb.exe on the host"]
fn a_version_help_and_doctor() {
    nanosb(&["--version"]).ok().has("nanosb ");
    let help = nanosb(&["--help"]).ok();
    for c in [
        "supervise",
        "logs",
        "attach",
        "apply",
        "restart",
        "describe",
        "pull",
        "images",
        "run",
        "exec",
        "ps",
        "stop",
        "pause",
        "resume",
        "rm",
        "doctor",
        "capacity",
        "cleanup",
        "sessions",
        "cache",
        "projects",
        "projects-forget",
        "gc",
    ] {
        assert!(
            help.out.contains(&format!("  {c}")),
            "help lacks {c}: {}",
            help.out
        );
    }

    let text = nanosb(&["doctor"]).ok();
    for t in [
        "Windows 11",
        "x64 processor",
        "Virtualization enabled in firmware",
        "Windows Hypervisor Platform",
        "Create a VM partition (as this user)",
        "Runtime dependencies",
        "Free disk space",
        "Guest init",
        "Ready to run sandboxes.",
        "0 errors",
    ] {
        assert!(text.out.contains(t), "doctor lacks {t:?}: {}", text.out);
    }
    // Logs live under the nanosandbox home.
    assert!(
        text.out
            .contains(&home().join("logs").display().to_string()),
        "{}",
        text.out
    );
    let j = nanosb(&["--format", "json", "doctor"]).ok().json();
    assert_eq!(j["ok"], true);
    assert_eq!(j["platform"], "windows");
    let checks = j["checks"].as_array().unwrap();
    assert_eq!(checks.len(), 8, "{j}");
    assert!(checks.iter().all(|c| c["status"] == "ok"), "{j}");

    // A failing check names its fix and exits 1: point the support files at
    // an empty directory.
    let empty = scratch("empty-deps");
    let o = cmd(&["--format", "json", "doctor"])
        .env("NANOSB_DEPS_DIR", &empty)
        .output()
        .unwrap();
    assert_eq!(o.status.code(), Some(1));
    let j: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(j["ok"], false);
    let deps = j["checks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == "deps")
        .unwrap();
    assert_eq!(deps["status"], "fail");
    assert!(
        deps["fix"].as_str().unwrap().contains("install.ps1"),
        "{deps}"
    );
}

#[test]
#[ignore = "pulls images"]
fn b_pull_and_images() {
    nanosb(&["pull", &image()]).ok().has("Pulled");
    let text = nanosb(&["images"]).ok();
    assert!(text.out.contains("library/alpine"), "{}", text.out);
    let j = nanosb(&["--format", "json", "images"]).ok().json();
    let tag = image().rsplit(':').next().unwrap().to_string();
    assert!(
        j.as_array()
            .unwrap()
            .iter()
            .any(|i| i["reference"]["repository"] == "library/alpine"
                && i["reference"]["tag"] == tag.as_str()),
        "{j}"
    );
    // JSON pull.
    let j = nanosb(&["--format", "json", "pull", &image()]).ok().json();
    assert!(j.is_object(), "{j}");
    // A bad reference fails.
    nanosb(&["pull", &hub("docker.io/library/does-not-exist-nanosb:0")]).fails();
}

#[test]
#[ignore = "boots WHP microVMs"]
fn c_run_foreground_output_exit_codes_and_json() {
    let n1 = uniq("fg");
    let n2 = uniq("fg7");
    let n3 = uniq("fgj");
    let _c = Cleanup(vec![n1.clone(), n2.clone(), n3.clone()]);
    nanosb(&["run", "-f", "--name", &n1, &image(), "echo", "hello-run"])
        .ok()
        .has("hello-run");
    // The workload's own exit code is the CLI's exit code and is recorded.
    nanosb(&["run", "--name", &n2, &image(), "sh", "-c", "exit 7"]).code(7);
    let row = ps_row(&n2).unwrap();
    assert_eq!(row["status"], "Stopped");
    assert_eq!(row["exit_code"], 7, "{row}");
    // One that never ran is a failed start, with the reason in its state.
    let n0 = uniq("fg0");
    let _c0 = Cleanup(vec![n0.clone()]);
    nanosb(&["run", "--name", &n0, &image(), "/no/such"])
        .code(127)
        .has("\"/no/such\" was not found in the sandbox");
    let state = home().join("sandboxes").join(&n0).join("state.json");
    let state: serde_json::Value = serde_json::from_slice(&std::fs::read(state).unwrap()).unwrap();
    assert_eq!(state["state"], "error", "{state:#}");
    assert_eq!(state["failure"]["phase"], "guest", "{state:#}");
    let j = nanosb(&[
        "--format",
        "json",
        "run",
        "--name",
        &n3,
        &image(),
        "sh",
        "-c",
        "echo json-out; exit 3",
    ])
    .code(3)
    .json();
    assert_eq!(j["exit_code"], 3);
    assert_eq!(j["sandbox"], n3.as_str());
    assert!(j["output"].as_str().unwrap().contains("json-out"), "{j}");
    // -v reports progress on stderr.
    let n4 = uniq("fgv");
    let _c4 = Cleanup(vec![n4.clone()]);
    let r = nanosb(&["-v", "run", "--name", &n4, &image(), "true"]).ok();
    assert!(r.err.contains("finished"), "{r:#?}");
}

#[test]
#[ignore = "boots WHP microVMs"]
fn d_run_resource_user_and_port_flags_reach_the_guest() {
    let n = uniq("res");
    let _c = Cleanup(vec![n.clone()]);
    let script = "nproc; awk '/MemTotal/{print int($2/1024)}' /proc/meminfo; \
                  df -m / | awk 'NR==2{print $2}'; \
                  sh -c 'i=0; while [ $i -lt 120 ]; do sleep 30 & i=$((i+1)); echo $i > /tmp/n; done' 2>/dev/null; \
                  read n < /tmp/n; echo spawned=$n; read m < /sys/fs/cgroup/nanosb/pids.max; echo max=$m";
    let r = nanosb(&[
        "run",
        "-f",
        "--name",
        &n,
        "--cpus",
        "3",
        "--memory",
        "1536",
        "--disk",
        "3000",
        "--max-pids",
        "64",
        &image(),
        "sh",
        "-c",
        script,
    ])
    .ok();
    let lines: Vec<&str> = r
        .out
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    let nums: Vec<u64> = lines.iter().filter_map(|l| l.parse().ok()).collect();
    assert!(nums.len() >= 3, "{r:#?}");
    assert_eq!(nums[0], 3, "nproc: {r:#?}");
    assert!(
        (1200..=1536).contains(&nums[1]),
        "MemTotal MiB {}: {r:#?}",
        nums[1]
    );
    assert!(
        (2500..=3100).contains(&nums[2]),
        "rootfs MiB {}: {r:#?}",
        nums[2]
    );
    // A fork bomb of 120 sleeps stops at the limit (shells and the exec
    // server count too), and the guest reports the limit it runs under.
    let field = |k: &str| -> u64 {
        lines
            .iter()
            .find_map(|l| l.strip_prefix(k))
            .and_then(|v| v.parse().ok())
            .unwrap_or_else(|| panic!("no {k}: {r:#?}"))
    };
    assert_eq!(field("max="), 64, "{r:#?}");
    let spawned = field("spawned=");
    assert!(
        (30..64).contains(&spawned),
        "--max-pids 64: {spawned} of 120 forks succeeded: {r:#?}"
    );

    // --user / --home / --workdir.
    let n2 = uniq("usr");
    let _c2 = Cleanup(vec![n2.clone()]);
    let r = nanosb(&[
        "run",
        "-f",
        "--name",
        &n2,
        "--user",
        "1234:1234",
        "--home",
        "/home/u1",
        "--workdir",
        "/tmp",
        &image(),
        "sh",
        "-c",
        "echo id=$(id -u):$(id -g) home=$HOME pwd=$(pwd)",
    ])
    .ok();
    assert!(
        r.out.contains("id=1234:1234 home=/home/u1 pwd=/tmp"),
        "{r:#?}"
    );
    let n3 = uniq("root");
    let _c3 = Cleanup(vec![n3.clone()]);
    nanosb(&[
        "run",
        "-f",
        "--name",
        &n3,
        "--run-as-root",
        &image(),
        "id",
        "-u",
    ])
    .ok()
    .has("0");

    // -p HOST:GUEST forwards a host port to the guest.
    let n4 = uniq("port");
    let _c4 = Cleanup(vec![n4.clone()]);
    nanosb(&[
        "run",
        "-d",
        "--name",
        &n4,
        "-p",
        "18087:8080",
        &image(),
        "sh",
        "-c",
        "while true; do printf 'HTTP/1.0 200 OK\\r\\n\\r\\nhello-port\\n' | nc -l -p 8080; done",
    ])
    .ok();
    let body = wait_for(60, "port forward answers", || {
        let mut s = std::net::TcpStream::connect("127.0.0.1:18087").ok()?;
        s.set_read_timeout(Some(Duration::from_secs(5))).ok()?;
        let _ = s.write_all(b"GET / HTTP/1.0\r\n\r\n");
        let mut b = String::new();
        let _ = s.read_to_string(&mut b);
        b.contains("hello-port").then_some(b)
    });
    assert!(body.contains("200 OK"), "{body}");
}

#[test]
#[ignore = "boots WHP microVMs"]
fn e_run_env_and_env_file() {
    let dir = scratch("env files");
    let f = dir.join("my vars ü.env");
    write(&f, "A=1\n# comment\nB=two words\n");
    let n = uniq("env");
    let _c = Cleanup(vec![n.clone()]);
    let r = nanosb(&[
        "run",
        "-f",
        "--name",
        &n,
        "-e",
        "X=y",
        "--env",
        "Z=last",
        "--env-file",
        f.to_str().unwrap(),
        &image(),
        "sh",
        "-c",
        "echo \"X=$X Z=$Z A=$A B=$B\"",
    ])
    .ok();
    assert!(r.out.contains("X=y Z=last A=1 B=two words"), "{r:#?}");
    // A missing env file is an error, not a silent no-op.
    nanosb(&[
        "run",
        "--name",
        &uniq("envx"),
        "--env-file",
        r"C:\no\such file.env",
        &image(),
        "true",
    ])
    .fails();
}

#[test]
#[ignore = "boots WHP microVMs"]
fn f_detached_lifecycle_ps_describe_logs_exec_pause_attach_stop_restart_rm() {
    let n = uniq("life");
    let _c = Cleanup(vec![n.clone()]);
    let r = nanosb(&[
        "run",
        "-d",
        "--exec",
        "--name",
        &n,
        "--cpus",
        "2",
        "--memory",
        "1024",
        &image(),
        "sh",
        "-c",
        "i=0; while true; do echo tick$i; i=$((i+1)); sleep 1; done",
    ])
    .ok();
    assert_eq!(r.out.trim(), n);

    // ps (text and JSON).
    let ps = nanosb(&["ps"]).ok();
    assert!(ps.out.contains(&n) && ps.out.contains("Running"), "{ps:#?}");
    let row = wait_status(&n, "Running", 30);
    assert_eq!(row["mode"], "supervised");
    assert!(row["exit_code"].is_null());
    let all = nanosb(&["--format", "json", "ps"]).ok().json();
    assert!(all
        .as_array()
        .unwrap()
        .iter()
        .any(|v| v["name"] == n.as_str()));

    // describe.
    let d = nanosb(&["describe", &n]).ok();
    for want in [
        format!("Name:      {n}"),
        "State:     Running".to_string(),
        "CPUs:      2".to_string(),
        "Memory:    1024 MB".to_string(),
        "Command:   sh -c".to_string(),
        "console.log".to_string(),
    ] {
        assert!(d.out.contains(&want), "describe lacks {want:?}: {d:#?}");
    }
    nanosb(&["describe", "no-such-sandbox-x"]).fails();

    // logs: whole file, --tail (bytes), -f streams new lines.
    wait_for(60, "ticks in the console log", || {
        nanosb(&["logs", &n]).out.contains("tick3").then_some(())
    });
    let t = nanosb(&["logs", &n, "--tail", "6"]).ok();
    assert!(t.out.len() <= 6 && !t.out.contains("tick0"), "{t:#?}");
    let mut follow = KillOnDrop(spawn(&["logs", "-f", &n]));
    let buf = capture(&mut follow.0);
    let start = tick_count(&nanosb(&["logs", &n]).out);
    wait_for(30, "logs -f streams a new tick", || {
        let s = buf.lock().unwrap().clone();
        s.contains(&format!("tick{}", start + 2)).then_some(())
    });
    drop(follow);

    // exec: exit codes, --shell, -f, -t.
    let r = sh(&n, "echo out; echo err 1>&2; exit 5");
    assert_eq!(r.code, 5, "{r:#?}");
    assert_eq!(r.out.trim(), "out");
    assert!(r.err.contains("err"), "{r:#?}");
    nanosb(&["exec", "--shell", &n, "--", "echo", "$((6*7))"])
        .ok()
        .has("42");
    nanosb(&[
        "exec",
        "-f",
        &n,
        "--",
        "sh",
        "-c",
        "echo s1; sleep 1; echo s2",
    ])
    .ok()
    .has("s2");
    let mut tty = spawn(&[
        "exec",
        "-t",
        &n,
        "--",
        "sh",
        "-c",
        "tty; read x; echo got-$x",
    ]);
    tty.stdin.take().unwrap().write_all(b"abc\n").unwrap();
    let o = wait_child(tty, 30);
    assert!(o.contains("/dev/pts/") && o.contains("got-abc"), "{o}");

    // pause freezes the guest: no ticks and exec waits; resume continues.
    nanosb(&["pause", &n]).ok().has("Paused");
    std::thread::sleep(Duration::from_secs(2));
    let frozen = tick_count(&nanosb(&["logs", &n]).out);
    let mut waiting = spawn(&["exec", &n, "--", "echo", "after-resume"]);
    std::thread::sleep(Duration::from_secs(4));
    assert_eq!(
        tick_count(&nanosb(&["logs", &n]).out),
        frozen,
        "ticks advanced while paused"
    );
    assert!(
        waiting.try_wait().unwrap().is_none(),
        "exec finished while the sandbox was paused"
    );
    nanosb(&["resume", &n]).ok().has("Resumed");
    let o = wait_child_status(&mut waiting, 60);
    assert_eq!(o.0, 0, "{}", o.1);
    assert!(o.1.contains("after-resume"), "{}", o.1);
    wait_for(30, "ticks again after resume", || {
        (tick_count(&nanosb(&["logs", &n]).out) > frozen + 1).then_some(())
    });

    // rm without -f refuses a running sandbox.
    nanosb(&["rm", &n]).fails().has("-f");

    // stop: requested, so the recorded exit code is 0.
    nanosb(&["stop", &n]).ok();
    let row = wait_status(&n, "Stopped", 60);
    assert_eq!(row["exit_code"], 0, "requested stop must record 0: {row}");
    nanosb(&["exec", &n, "--", "true"])
        .fails()
        .has("not running");
    nanosb(&["pause", &n]).fails();

    // restart: from its saved config, running again with a fresh console.
    nanosb(&["restart", &n]).ok().has("Restarted");
    wait_status(&n, "Running", 60);
    wait_for(60, "ticks after restart", || {
        sh(&n, "true").code.eq(&0).then_some(())
    });
    nanosb(&["describe", &n]).ok().has("State:     Running");

    // rm -f stops and removes; ps -a no longer lists it.
    nanosb(&["rm", "-f", &n]).ok();
    assert!(ps_row(&n).is_none(), "still listed after rm -f");
    nanosb(&["rm", &n]).fails();
}

#[test]
#[ignore = "boots WHP microVMs"]
fn g_attach_streams_the_console_and_forwards_input() {
    let n = uniq("att");
    let _c = Cleanup(vec![n.clone()]);
    nanosb(&[
        "run",
        "-d",
        "--name",
        &n,
        &image(),
        "sh",
        "-c",
        "echo attach-ready; while read l; do echo got:$l; [ \"$l\" = bye ] && exit 4; done",
    ])
    .ok();
    let mut a = KillOnDrop(spawn(&["attach", &n]));
    let buf = capture(&mut a.0);
    let mut input = a.0.stdin.take().unwrap();
    std::thread::sleep(Duration::from_secs(2));
    input.write_all(b"hello\n").unwrap();
    input.flush().unwrap();
    wait_for(60, "attach shows the echoed input", || {
        buf.lock().unwrap().contains("got:hello").then_some(())
    });
    input.write_all(b"bye\n").unwrap();
    input.flush().unwrap();
    // The console exits on its own (code 4): attach returns.
    let deadline = Instant::now() + Duration::from_secs(60);
    let status = loop {
        if let Some(s) = a.0.try_wait().unwrap() {
            break s;
        }
        assert!(
            Instant::now() < deadline,
            "attach did not return: {}",
            buf.lock().unwrap()
        );
        std::thread::sleep(Duration::from_millis(200));
    };
    assert!(status.success(), "attach exit {status:?}");
    let row = wait_status(&n, "Stopped", 60);
    assert_eq!(
        row["exit_code"], 4,
        "a VM that exits on its own records its code: {row}"
    );
    nanosb(&["attach", &n]).fails().has("not running");
}

#[test]
#[ignore = "boots WHP microVMs"]
fn h_delete_alias_and_kill_records_zero() {
    let n = uniq("del");
    let _c = Cleanup(vec![n.clone()]);
    nanosb(&["run", "-d", "--name", &n, &image(), "sleep", "1000"]).ok();
    wait_status(&n, "Running", 60);
    nanosb(&["delete", "-f", &n]).ok();
    assert!(ps_row(&n).is_none());
}

#[test]
#[ignore = "boots WHP microVMs"]
fn i_apply_manifest_windows_paths_dry_run_force_only_prune() {
    let dir = scratch("apply proj ü");
    let share = dir.join("host share");
    write(&share.join("in.txt"), "from-host\n");
    let envf = dir.join("env files").join("a.env");
    write(&envf, "FROM_FILE=yes\n");
    let a = uniq("apa");
    let b = uniq("apb");
    let _c = Cleanup(vec![a.clone(), b.clone()]);
    let manifest = |with_b: bool, cpus_a: u32| {
        let mut y = format!(
            "sandboxes:\n  {a}:\n    image: {img}\n    cpus: {cpus_a}\n    memory: 1024\n    \
             env_file: {envf}\n    env:\n      INLINE: v1\n    mounts:\n      - host: {share}\n        container: /share\n      \
             - host: 'env files'\n        container: /rel\n        readonly: true\n",
            img = image(),
            envf = yq(&envf.display().to_string()),
            share = yq(&share.display().to_string().replace('\\', "/")),
        );
        if with_b {
            y.push_str(&format!(
                "  {b}:\n    image: {img}\n    memory: 1024\n",
                img = image()
            ));
        }
        write(&dir.join("sandbox.yml"), &y);
    };
    manifest(true, 2);
    let file = dir.join("sandbox.yml").display().to_string();

    // --dry-run changes nothing.
    let j = nanosb(&["--format", "json", "apply", "-f", &file, "--dry-run"])
        .ok()
        .json();
    let acts: Vec<String> = j
        .as_array()
        .unwrap()
        .iter()
        .map(|r| {
            format!(
                "{}={}",
                r["name"].as_str().unwrap(),
                r["action"].as_str().unwrap()
            )
        })
        .collect();
    assert!(
        acts.contains(&format!("{a}=created")) && acts.contains(&format!("{b}=created")),
        "{j}"
    );
    assert!(ps_row(&a).is_none(), "dry-run created a sandbox");

    // apply (directory form).
    nanosb(&["apply", "-f", &dir.display().to_string()])
        .ok()
        .has("created");
    wait_status(&a, "Running", 90);
    wait_status(&b, "Running", 90);
    let r = sh(
        &a,
        "cat /share/in.txt; echo $FROM_FILE $INLINE; ls /rel; echo g > /share/out.txt",
    );
    assert_eq!(r.code, 0, "{r:#?}");
    assert!(
        r.out.contains("from-host") && r.out.contains("yes v1") && r.out.contains("a.env"),
        "{r:#?}"
    );
    assert_eq!(
        std::fs::read_to_string(share.join("out.txt"))
            .unwrap()
            .trim(),
        "g"
    );
    let d = nanosb(&["describe", &a]).ok();
    assert!(
        d.out.contains("/share") && d.out.contains("CPUs:      2"),
        "{d:#?}"
    );

    // Re-apply: unchanged. --force: recreated.
    nanosb(&["apply", "-f", &file]).ok().has("unchanged");
    let j = nanosb(&[
        "--format",
        "json",
        "apply",
        "-f",
        &file,
        "--force",
        "--sandbox",
        &a,
    ])
    .ok()
    .json();
    let rows = j.as_array().unwrap();
    assert_eq!(rows.len(), 1, "--sandbox applies one: {j}");
    assert_eq!(rows[0]["action"], "recreated");
    wait_status(&a, "Running", 90);

    // A changed manifest recreates only what changed; --prune removes b.
    manifest(false, 3);
    let j = nanosb(&["--format", "json", "apply", "-f", &file, "--prune"])
        .ok()
        .json();
    let s = j.to_string();
    assert!(s.contains(&a) && s.contains("recreated"), "{j}");
    wait_status(&a, "Running", 90);
    nanosb(&["describe", &a]).ok().has("CPUs:      3");
    wait_for(60, "b pruned", || ps_row(&b).is_none().then_some(()));
    nanosb(&["apply", "-f", r"C:\no such\sandbox.yml"]).fails();
}

#[test]
#[ignore = "boots WHP microVMs"]
fn j_supervise_detached_and_foreground() {
    let dir = scratch("supervise");
    let spec = dir.join("spec.json");
    let n = uniq("sup");
    let nf = uniq("supf");
    let _c = Cleanup(vec![n.clone(), nf.clone()]);
    write(
        &spec,
        &serde_json::json!({
            "image": image(), "memory_mb": 1024, "command": "sh",
            "command_args": ["-c", "echo supervised-up; sleep 100000"],
        })
        .to_string(),
    );
    let r = nanosb(&["supervise", "--name", &n, "--spec", spec.to_str().unwrap()]).ok();
    let pid: u32 = r.out.trim().parse().unwrap_or_else(|_| panic!("{r:#?}"));
    assert!(pid > 0);
    wait_status(&n, "Running", 90);
    wait_for(60, "console of the supervised sandbox", || {
        nanosb(&["logs", &n])
            .out
            .contains("supervised-up")
            .then_some(())
    });
    nanosb(&["stop", &n]).ok();
    assert_eq!(wait_status(&n, "Stopped", 60)["exit_code"], 0);

    // --foreground: prints the pid once running, then exits with the sandbox.
    let mut fg = KillOnDrop(spawn(&[
        "supervise",
        "--foreground",
        "--name",
        &nf,
        "--spec",
        spec.to_str().unwrap(),
    ]));
    let buf = capture(&mut fg.0);
    wait_for(120, "foreground supervise prints its pid", || {
        buf.lock().unwrap().trim().parse::<u32>().ok()
    });
    assert_eq!(ps_row(&nf).unwrap()["status"], "Running");
    nanosb(&["stop", &nf]).ok();
    let st = wait_child_status(&mut fg.0, 60);
    assert_eq!(
        st.0, 0,
        "foreground supervise after a requested stop: {}",
        st.1
    );
}

#[test]
#[ignore = "boots WHP microVMs"]
fn k_capacity_reports_running_sandboxes() {
    let n = uniq("cap");
    let _c = Cleanup(vec![n.clone()]);
    nanosb(&[
        "run",
        "-d",
        "--name",
        &n,
        "--cpus",
        "2",
        "--memory",
        "1280",
        &image(),
        "sleep",
        "100000",
    ])
    .ok();
    wait_status(&n, "Running", 60);
    let t = nanosb(&["capacity"]).ok();
    assert!(t.out.contains(&n), "{t:#?}");
    let j = nanosb(&["--format", "json", "capacity"]).ok().json();
    let s = j.to_string();
    assert!(s.contains(&n) && s.contains("1280"), "{j}");
}

#[test]
#[ignore = "boots a Docker-in-microVM sandbox"]
fn l_docker_sandbox_through_apply_describe_ps() {
    let img = std::env::var("NANOSB_TEST_DOCKER_IMAGE")
        .unwrap_or_else(|_| "ghcr.io/nanosandboxai/nanosandbox/claude-docker:5f7d67a".into());
    let dir = scratch("docker");
    let n = uniq("dkr");
    let _c = Cleanup(vec![n.clone()]);
    write(
        &dir.join("sandbox.yml"),
        &format!(
            "sandboxes:\n  {n}:\n    image: {img}\n    memory: 4096\n    cpus: 2\n    docker:\n      enabled: true\n"
        ),
    );
    nanosb(&["apply", "-f", &dir.display().to_string()]).ok();
    wait_status(&n, "Running", 300);
    wait_for(300, "docker ready in describe", || {
        nanosb(&["describe", &n])
            .out
            .contains("docker: ready")
            .then_some(())
    });
    let r = sh(
        &n,
        &format!(
            "docker info --format '{{{{.ServerVersion}}}}' && docker run --rm {} echo from-docker",
            hub("alpine:3.19")
        ),
    );
    assert_eq!(r.code, 0, "{r:#?}");
    assert!(r.out.contains("from-docker"), "{r:#?}");
    nanosb(&["stop", &n]).ok();
    assert_eq!(wait_status(&n, "Stopped", 120)["exit_code"], 0);
}

#[test]
#[ignore = "boots WHP microVMs"]
fn z_gc_and_cache_prune() {
    // gc --dry-run lists, gc removes dead supervisor dirs.
    let n = uniq("gc");
    nanosb(&["run", "--name", &n, &image(), "true"]).ok();
    let dir = home().join("sandboxes").join(&n);
    assert!(dir.exists());
    let dry = nanosb(&["gc", "--dry-run"]).ok();
    assert!(dry.out.contains("dry-run"), "{dry:#?}");
    assert!(dir.exists(), "dry-run removed {}", dir.display());
    nanosb(&["gc"]).ok();
    assert!(
        !dir.exists(),
        "gc kept the dead sandbox dir {}",
        dir.display()
    );

    nanosb(&["cache", "prune"]).ok();
    let j = nanosb(&["--format", "json", "cache", "prune", "--all"])
        .ok()
        .json();
    assert!(j.is_object(), "{j}");
    let imgs = nanosb(&["--format", "json", "images"]).ok().json();
    assert_eq!(
        imgs.as_array().map(Vec::len),
        Some(0),
        "cache prune --all kept images: {imgs}"
    );
}

fn tick_count(log: &str) -> u64 {
    log.lines()
        .filter_map(|l| l.trim().strip_prefix("tick"))
        .filter_map(|v| v.parse::<u64>().ok())
        .max()
        .unwrap_or(0)
}

fn wait_child(mut c: std::process::Child, secs: u64) -> String {
    wait_child_status(&mut c, secs).1
}

/// Wait for a child (killing it after `secs`) and return (code, stdout+stderr).
fn wait_child_status(c: &mut std::process::Child, secs: u64) -> (i32, String) {
    let deadline = Instant::now() + Duration::from_secs(secs);
    let status = loop {
        if let Some(s) = c.try_wait().unwrap() {
            break s;
        }
        if Instant::now() > deadline {
            let _ = c.kill();
            break c.wait().unwrap();
        }
        std::thread::sleep(Duration::from_millis(200));
    };
    let mut s = String::new();
    if let Some(mut o) = c.stdout.take() {
        let _ = o.read_to_string(&mut s);
    }
    if let Some(mut e) = c.stderr.take() {
        let _ = e.read_to_string(&mut s);
    }
    (status.code().unwrap_or(-1), s)
}
