#!/usr/bin/env bash
# Shared helpers for the guest egress benchmark (epic #288, TTY-11 #299).

NANOSB="${NANOSB:-nanosb}"

# Run a shell snippet inside sandbox $SANDBOX through the exec channel.
gexec() {
  "$NANOSB" exec "$SANDBOX" --shell -- "$1"
}

# Median of numbers on stdin (one per line).
median() {
  sort -g | awk '{a[NR]=$1} END {if (NR==0) {print "n/a"} else if (NR%2) {print a[(NR+1)/2]} else {print (a[NR/2]+a[NR/2+1])/2}}'
}

# p95 of numbers on stdin.
p95() {
  sort -g | awk '{a[NR]=$1} END {if (NR==0) {print "n/a"} else {i=int(NR*0.95+0.5); if (i<1) i=1; print a[i]}}'
}
