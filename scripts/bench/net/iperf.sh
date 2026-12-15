#!/usr/bin/env bash
# Guest -> host TCP throughput with iperf3 (the guest image must ship iperf3).
# Starts a one-shot iperf3 server on the host and runs the client in the
# guest against HOST_ADDR (gvproxy: 192.168.127.254; TSI: the host's LAN IP).
# Usage: SANDBOX=<name> [HOST_ADDR=..] scripts/bench/net/iperf.sh [seconds]
set -euo pipefail
. "$(dirname "$0")/lib.sh"
SECS="${1:-10}"
HOST_ADDR="${HOST_ADDR:-192.168.127.254}"
PORT="${IPERF_PORT:-5201}"
iperf3 -s -1 -p "$PORT" >/dev/null 2>&1 &
srv=$!
trap 'kill $srv 2>/dev/null || true' EXIT
sleep 0.5
up="$(gexec "iperf3 -c $HOST_ADDR -p $PORT -t $SECS -J" | awk -F: '/"bits_per_second"/ {gsub(/[ ,]/,"",$2); v=$2} END {printf "%.0f", v/1e6}')"
iperf3 -s -1 -p "$PORT" >/dev/null 2>&1 &
srv=$!
sleep 0.5
down="$(gexec "iperf3 -c $HOST_ADDR -p $PORT -t $SECS -R -J" | awk -F: '/"bits_per_second"/ {gsub(/[ ,]/,"",$2); v=$2} END {printf "%.0f", v/1e6}')"
echo "$up $down"
