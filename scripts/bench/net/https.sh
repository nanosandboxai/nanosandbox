#!/usr/bin/env bash
# HTTPS request latency from inside the guest: connect, TLS and total time.
# Usage: SANDBOX=<name> scripts/bench/net/https.sh [url] [samples]
set -euo pipefail
. "$(dirname "$0")/lib.sh"
URL="${1:-https://www.google.com/generate_204}"
N="${2:-20}"
out="$(gexec "for i in \$(seq $N); do curl -so /dev/null -w '%{time_connect} %{time_appconnect} %{time_total}\n' '$URL'; done")"
for col in 1 2 3; do
  vals="$(echo "$out" | awk -v c=$col '{print $c*1000}')"
  printf '%s ' "$(echo "$vals" | median)" "$(echo "$vals" | p95)"
done
echo
