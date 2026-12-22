#!/usr/bin/env bash
# Spike D (activity-monitoring roadmap) and plan 4 items 1-3 on Linux/KVM.
# In a sandbox whose workload runs as a non-root user:
#   - `nanosb exec` (no workload_user in the request) runs as that user, not
#     as the resident root exec agent (item 1: effective uids unchanged);
#   - the workload cannot rewrite /.nanosb_user.json (init makes it root-owned
#     and read-only) nor replace the exec agent / kernel-sensor relay binary (its own
#     read-only share at /.nanosb-bin) (items 2, 3; spike D question 1);
#   - the boot env file flow still works: the env reached the workload and
#     the file is gone from the writable /agent share (spike D question 2).
#
# Usage: spike-d-e2e.sh <nanosb binary>
set -euo pipefail
BIN="${1:?usage: spike-d-e2e.sh <nanosb binary>}"
NAME="spike-d-$$"
HOME_DIR="${NANOSB_HOME:-$HOME/.nanosandbox}"
SBX="$HOME_DIR/sandboxes/$NAME"
cleanup() { "$BIN" stop "$NAME" >/dev/null 2>&1 || true; "$BIN" rm -f "$NAME" >/dev/null 2>&1 || true; }
trap cleanup EXIT
cleanup

cat > /tmp/spike-d-spec.json <<'EOF'
{
  "name": "spike-d",
  "image": "docker.io/library/alpine:latest",
  "cpus": 1,
  "memory_mb": 512,
  "timeout_secs": 300,
  "user": "1000:1000",
  "env": {"SPIKE_D_MARK": "env-reached"},
  "network": {"enabled": false},
  "command": "/bin/sleep",
  "command_args": ["280"]
}
EOF
"$BIN" supervise --name "$NAME" --spec /tmp/spike-d-spec.json
for _ in $(seq 1 60); do grep -q '"exec_ready": *true' "$SBX/state.json" 2>/dev/null && break; sleep 1; done
grep -q '"exec_ready": *true' "$SBX/state.json" || { echo "FAIL: exec channel never ready"; tail -30 "$SBX/logs/console.log" 2>/dev/null; exit 1; }

"$BIN" exec "$NAME" --shell -- '
printf "uid=%s\n" "$(id -u)"
printf "user_file_owner=%s\n" "$(stat -c %u /.nanosb_user.json 2>/dev/null)"
printf "user_file_mode=%s\n" "$(stat -c %a /.nanosb_user.json 2>/dev/null)"
if echo "{\"uid\":0}" > /.nanosb_user.json 2>/dev/null; then echo user_file_write=allowed; else echo user_file_write=denied; fi
if cp /bin/busybox /.nanosb-bin/exec-agent 2>/dev/null; then echo agent_replace=allowed; else echo agent_replace=denied; fi
if touch /.nanosb-bin/x 2>/dev/null; then echo agent_share_write=allowed; else echo agent_share_write=denied; fi
printf "old_agent_path=%s\n" "$([ -e /agent/exec-agent ] && echo present || echo absent)"
printf "env_file=%s\n" "$([ -e /agent/env ] && echo present || echo absent)"
if wget -q -T 3 -O /dev/null http://1.1.1.1/ 2>/dev/null; then echo egress=allowed; else echo egress=denied; fi
w=$(pgrep -x sleep | head -1)
printf "env_reached=%s\n" "$(tr "\0" "\n" < /proc/$w/environ 2>/dev/null | grep -c "^SPIKE_D_MARK=env-reached" || true)"
' > /tmp/spike-d.txt 2>&1 || true
cat /tmp/spike-d.txt

python3 - <<'PY'
import sys
kv = dict(l.strip().split("=", 1) for l in open("/tmp/spike-d.txt") if "=" in l)
fail = []
def need(c, what):
    print(("ok   " if c else "FAIL ") + what)
    if not c: fail.append(what)
need(kv.get("uid") == "1000", f"nanosb exec runs as the workload user (uid {kv.get('uid')})")
need(kv.get("user_file_owner") == "0", f"/.nanosb_user.json is root-owned (owner {kv.get('user_file_owner')}, mode {kv.get('user_file_mode')})")
need(kv.get("user_file_write") == "denied", "workload cannot rewrite /.nanosb_user.json")
need(kv.get("agent_replace") == "denied", "workload cannot replace the exec agent binary")
need(kv.get("agent_share_write") == "denied", "the agent binary share is read-only")
need(kv.get("old_agent_path") == "absent", "no binary left on the writable /agent share")
need(kv.get("env_file") == "absent", "boot env file consumed and removed (spike D question 2)")
need(kv.get("env_reached") == "1", "boot env reached the workload")
need(kv.get("egress") == "denied", "networking disabled: no egress (TSI off), exec channel still works")
sys.exit(1 if fail else 0)
PY
echo "PASS: spike D / plan 4 on Linux/KVM"
