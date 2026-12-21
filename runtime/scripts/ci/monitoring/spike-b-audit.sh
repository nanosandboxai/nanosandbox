#!/usr/bin/env bash
# Spike B: Linux audit inside the libkrunfw guest kernel, on Linux/KVM.
#
# Boots alpine through `nanosb supervise --spec` (the cloud front door) with
# spike-b-probe.sh delivered as a spec script, collects its `SPIKEB` answers
# from the console log, and writes a markdown report. Fails only when the probe
# could not run; the measurements are the spike's answers, not gates.
#
# Usage: spike-b-audit.sh <nanosb binary> [report.md]
set -euo pipefail

BIN="${1:?usage: spike-b-audit.sh <nanosb binary> [report.md]}"
REPORT="${2:-spike-b-report.md}"
HERE="$(cd "$(dirname "$0")" && pwd)"
NAME="spike-b-$$"
HOME_DIR="${NANOSB_HOME:-$HOME/.nanosandbox}"

python3 - "$HERE/spike-b-probe.sh" > /tmp/spike-b-spec.json <<'PY'
import json, sys
probe = open(sys.argv[1]).read()
print(json.dumps({
    "name": "spike-b",
    "image": "docker.io/library/alpine:latest",
    "cpus": 2,
    "memory_mb": 1024,
    "timeout_secs": 600,
    "network": {"enabled": True},
    "command": "/bin/sh",
    "command_args": ["/.nanosb/scripts/probe.sh"],
    "scripts": {"probe.sh": probe},
}))
PY

# Boot cost of the stock kernel, as the baseline for an audit overlay.
START=$(date +%s%3N)
"$BIN" run --name "$NAME-boot" --timeout 120 docker.io/library/alpine:latest /bin/true
BOOT_MS=$(( $(date +%s%3N) - START ))
"$BIN" rm -f "$NAME-boot" >/dev/null 2>&1 || true

"$BIN" supervise --foreground --name "$NAME" --spec /tmp/spike-b-spec.json || true

LOG="$HOME_DIR/sandboxes/$NAME/logs/console.log"
[ -f "$LOG" ] || { echo "FAIL: no console log at $LOG"; exit 1; }
grep -a 'SPIKEB ' "$LOG" | sed 's/.*SPIKEB //' > /tmp/spike-b-answers.txt || true
cat /tmp/spike-b-answers.txt

python3 - /tmp/spike-b-answers.txt "$REPORT" "$BOOT_MS" <<'PY'
import sys, re
answers, report, boot_ms = sys.argv[1], sys.argv[2], sys.argv[3]
kv = {}
for line in open(answers):
    for m in re.finditer(r'(\w+)=(\S*)', line.strip()):
        kv.setdefault(m.group(1), m.group(2))
def avg(k):
    v = kv.get(k, "")
    xs = [int(x) for x in v.split(",") if x.isdigit()]
    return sum(xs) / len(xs) if xs else None
def pct(a, b):
    a, b = avg(a), avg(b)
    return f"{(a / b - 1) * 100:+.1f} %" if a and b else "n/a"
def rc(k):
    v = kv.get(k)
    return "refused" if v not in (None, "0") else ("ACCEPTED" if v == "0" else "n/a")
done = "done" in open(answers).read()
rows = [
    ("Kernel", f"{kv.get('kernel','?')} ({kv.get('arch','?')})"),
    ("Stock VM boot + `/bin/true`", f"{boot_ms} ms"),
    ("auditctl in guest", kv.get("auditctl", "?")),
    ("Exec storm, no rules", f"{avg('base_exec_ms')} ms"),
    ("Exec storm, rules, no daemon", f"{avg('nodaemon_exec_ms')} ms ({pct('nodaemon_exec_ms','base_exec_ms')})"),
    ("Exec storm, rules + auditd", f"{avg('daemon_exec_ms')} ms ({pct('daemon_exec_ms','base_exec_ms')})"),
    ("File loop in /tmp, rules + auditd", f"{avg('daemon_file_ms')} ms ({pct('daemon_file_ms','base_file_ms')})"),
    ("Exec storm, auditd SIGSTOPped (backlog_wait_time 0)", f"{avg('stopped_daemon_exec_ms')} ms ({pct('stopped_daemon_exec_ms','base_exec_ms')})"),
    ("Records reaching kmsg without a daemon", kv.get("nodaemon_kmsg_audit_lines", "?")),
    ("EXECVE records written by auditd", kv.get("audit_log_execve_records", "?")),
    ("Lock (`auditctl -e 2`)", "ok" if kv.get("lock_rc") == "0" else f"rc={kv.get('lock_rc')}"),
    ("Locked: delete rules", rc("locked_delete_rules_rc")),
    ("Locked: disable audit", rc("locked_disable_rc")),
    ("Locked: add a rule", rc("locked_add_rule_rc")),
    ("Locked: change backlog_wait_time", rc("locked_set_wait_rc")),
    ("Rules still loaded after attempts", kv.get("rules_after_lock", "?")),
    ("Daemon killed + new daemon registered while locked", f"old pid {kv.get('hijack_old_pid','?')} -> new pid {kv.get('hijack_new_pid','?')}"),
    ("`/proc/kcore` readable by guest root", kv.get("kcore_readable", "?")),
    ("kptr_restrict / dmesg_restrict", f"{kv.get('sysctl_kptr_restrict')} / {kv.get('sysctl_dmesg_restrict')}"),
    ("unprivileged_bpf_disabled / perf_event_paranoid", f"{kv.get('sysctl_unprivileged_bpf_disabled')} / {kv.get('sysctl_perf_event_paranoid')}"),
    ("io_uring_disabled / unprivileged_userfaultfd", f"{kv.get('sysctl_io_uring_disabled')} / {kv.get('sysctl_unprivileged_userfaultfd')}"),
]
with open(report, "w") as f:
    f.write("## Spike B — audit in the libkrunfw guest kernel (Linux/KVM x86_64)\n\n")
    f.write("| Question | Answer |\n|---|---|\n")
    for q, a in rows:
        f.write(f"| {q} | {a} |\n")
    if not done:
        f.write("\n**The probe did not finish.**\n")
print(open(report).read())
sys.exit(0 if done and kv.get("auditctl") == "present" else 1)
PY
"$BIN" rm -f "$NAME" >/dev/null 2>&1 || true
