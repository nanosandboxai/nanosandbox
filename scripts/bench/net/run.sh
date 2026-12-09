#!/usr/bin/env bash
# Guest egress benchmark (epic #288, TTY-11 #299). Prints one Markdown table
# row for the report in docs/reports/2026-12-guest-egress-benchmark.md.
#
# Usage: scripts/bench/net/run.sh <sandbox> <backend-label>
#   backend-label: gvproxy | tsi | passt (how to select each: see the report)
# Env: NANOSB (binary, default nanosb), HOST_ADDR (iperf3 target),
#      SKIP_IPERF=1 (guest image without iperf3).
set -euo pipefail
if [ $# -lt 2 ]; then
  sed -n '2,9p' "$0"
  exit 2
fi
export SANDBOX="$1"
LABEL="$2"
here="$(dirname "$0")"
read -r c50 c95 t50 t95 a50 a95 <<<"$("$here/https.sh")"
read -r d50 d95 <<<"$("$here/dns.sh")"
if [ "${SKIP_IPERF:-0}" = 1 ]; then
  up=n/a
  down=n/a
else
  read -r up down <<<"$("$here/iperf.sh")"
fi
echo "| backend | HTTPS connect p50/p95 ms | TLS done p50/p95 ms | total p50/p95 ms | DNS p50/p95 ms | iperf3 up / down Mbit/s |"
echo "|---|---|---|---|---|---|"
echo "| $LABEL | $c50 / $c95 | $t50 / $t95 | $a50 / $a95 | $d50 / $d95 | $up / $down |"
