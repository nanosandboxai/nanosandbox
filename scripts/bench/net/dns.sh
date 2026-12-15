#!/usr/bin/env bash
# DNS lookup latency from inside the guest (uncached names: a random label).
# Usage: SANDBOX=<name> scripts/bench/net/dns.sh [samples]
set -euo pipefail
. "$(dirname "$0")/lib.sh"
N="${1:-20}"
out="$(gexec "for i in \$(seq $N); do s=\$(date +%s%N); getent hosts \"x\$i-\$RANDOM.example.com\" >/dev/null 2>&1; getent hosts www.github.com >/dev/null; e=\$(date +%s%N); echo \$(( (e-s)/1000 )); done")"
vals="$(echo "$out" | awk '{print $1/1000}')"
echo "$(echo "$vals" | median) $(echo "$vals" | p95)"
