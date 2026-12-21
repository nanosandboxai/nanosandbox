#!/usr/bin/env bash
# Throughput gate for the recording exec proxy on Linux/KVM (plan 2, task 3):
# bulk `nanosb exec` output through a monitored sandbox (supervisor proxy +
# exec tap) must lose at most 3 % against an unmonitored one (`--no-monitor`,
# clients talk to libkrun's socket directly). Runs are interleaved to cancel
# runner drift and compared by median.
#
# Usage: exec-throughput.sh <nanosb binary> [MiB per run] [runs]
set -euo pipefail
BIN="${1:?usage: exec-throughput.sh <nanosb binary> [MiB] [runs]}"
MIB="${2:-256}"
RUNS="${3:-11}"
BYTES=$((MIB * 1024 * 1024))
HOME_DIR="${NANOSB_HOME:-$HOME/.nanosandbox}"
MON="tput-mon-$$"
RAW="tput-raw-$$"

cleanup() { "$BIN" rm -f "$MON" >/dev/null 2>&1 || true; "$BIN" rm -f "$RAW" >/dev/null 2>&1 || true; }
trap cleanup EXIT
cleanup

"$BIN" run --name "$MON" --exec --detach --timeout 600 docker.io/library/alpine:latest sleep 580
"$BIN" run --name "$RAW" --exec --detach --no-monitor --timeout 600 docker.io/library/alpine:latest sleep 580
for n in "$MON" "$RAW"; do
  for _ in $(seq 1 60); do grep -q '"exec_ready": *true' "$HOME_DIR/sandboxes/$n/state.json" 2>/dev/null && break; sleep 1; done
  grep -q '"exec_ready": *true' "$HOME_DIR/sandboxes/$n/state.json" || { echo "FAIL: $n exec channel never ready"; exit 1; }
done

# One run: seconds to stream $BYTES of text out of the guest; checks the count.
run_once() {
  local name="$1" start end got
  start=$(python3 -c "import time; print(time.time_ns())")
  got=$("$BIN" exec "$name" --shell -- "yes 0123456789abcdef | head -c $BYTES" | wc -c)
  end=$(python3 -c "import time; print(time.time_ns())")
  [ "$got" -eq "$BYTES" ] || { echo "FAIL: $name returned $got of $BYTES bytes" >&2; exit 1; }
  echo $(( (end - start) / 1000 ))   # microseconds
}

run_once "$MON" >/dev/null; run_once "$RAW" >/dev/null   # warm-up
: > /tmp/tput-mon.txt; : > /tmp/tput-raw.txt
for i in $(seq 1 "$RUNS"); do
  if [ $((i % 2)) -eq 1 ]; then
    run_once "$MON" >> /tmp/tput-mon.txt; run_once "$RAW" >> /tmp/tput-raw.txt
  else
    run_once "$RAW" >> /tmp/tput-raw.txt; run_once "$MON" >> /tmp/tput-mon.txt
  fi
done
"$BIN" stop "$MON" >/dev/null 2>&1 || true
for _ in $(seq 1 30); do grep -q '"state": *"stopped"' "$HOME_DIR/sandboxes/$MON/state.json" 2>/dev/null && break; sleep 1; done
"$BIN" activity show "$MON" --json > /tmp/tput-events.jsonl

python3 - "$BYTES" "$RUNS" <<'PY'
import json, statistics, sys
size, runs = int(sys.argv[1]), int(sys.argv[2])
mon = [int(x) / 1e6 for x in open("/tmp/tput-mon.txt")]   # seconds
raw = [int(x) / 1e6 for x in open("/tmp/tput-raw.txt")]
mbs = lambda secs: size / statistics.median(secs) / 1e6
m, r = mbs(mon), mbs(raw)
loss = (r - m) / r * 100
print(f"unmonitored {r:.1f} MB/s | monitored {m:.1f} MB/s | loss {loss:.2f} % "
      f"(median of {runs}; runs mon={['%.2f' % x for x in mon]} raw={['%.2f' % x for x in raw]})")
ev = [json.loads(l) for l in open("/tmp/tput-events.jsonl")]
closes = [e for e in ev if e["kind"] == "exec.session.close" and e.get("stdout_bytes", 0) >= size]
lost = sum(1 for e in ev if e["kind"] == "sensor.lost" and e.get("source") == "exec")
fail = []
def need(c, what):
    print(("ok   " if c else "FAIL ") + what)
    if not c: fail.append(what)
need(len(closes) >= runs, f"monitored bulk sessions went through the proxy and were counted ({len(closes)})")
need(lost == 0, f"no exec chunks lost by the decoder ({lost} loss events)")
need(loss <= 3.0, f"throughput loss {loss:.2f} % within the 3 % gate")
sys.exit(1 if fail else 0)
PY
echo "PASS: exec proxy throughput on Linux/KVM"
