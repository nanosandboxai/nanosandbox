#!/bin/sh
# Spike B guest probe: Linux audit inside the libkrunfw guest kernel.
#
# Runs as guest root (PID 1's workload) in an alpine image. Prints one
# `SPIKEB key=value` line per answer; the host script turns them into the
# report. Never exits early: every question is answered or marked.
set +e

say() { echo "SPIKEB $*"; }
now_ms() { awk '{printf "%d", $1 * 1000}' /proc/uptime; }
# 3000 fork+exec of /bin/true: the workload the exec rules weigh on most.
storm() {
  s=$(now_ms); i=0
  while [ "$i" -lt 3000 ]; do /bin/true; i=$((i + 1)); done
  echo $(($(now_ms) - s))
}
# 1000 create/write/delete in /tmp: the workload the /tmp write watch weighs on.
files() {
  s=$(now_ms); i=0
  while [ "$i" -lt 1000 ]; do echo x > /tmp/spikeb.$i; rm -f /tmp/spikeb.$i; i=$((i + 1)); done
  echo $(($(now_ms) - s))
}
three() { a=$($1); b=$($1); c=$($1); echo "$a,$b,$c"; }

say "kernel=$(uname -r) arch=$(uname -m)"
apk add --no-cache audit >/dev/null 2>&1
say "apk_audit_rc=$?"
if ! command -v auditctl >/dev/null 2>&1; then
  say "auditctl=missing"; say "done"; exit 0
fi
say "auditctl=present"
auditctl -s 2>&1 | tr '\n' ' ' | sed 's/^/SPIKEB status_initial=/'; echo

# --- baseline ---------------------------------------------------------------
storm >/dev/null
say "base_exec_ms=$(three storm)"
say "base_file_ms=$(three files)"

# --- configure before locking (cannot change afterwards) ---------------------
auditctl -b 8192 >/dev/null 2>&1; say "set_backlog_rc=$?"
auditctl --backlog_wait_time 0 >/dev/null 2>&1; say "set_backlog_wait0_rc=$?"
auditctl -f 1 >/dev/null 2>&1; say "set_failure_printk_rc=$?"
auditctl -a always,exit -F arch=b64 -S execve -S execveat -S exit_group -k exec >/dev/null 2>&1
say "rule_exec_rc=$?"
auditctl -a always,exit -F arch=b64 -S connect -S bind -S accept4 -k net >/dev/null 2>&1
say "rule_net_rc=$?"
auditctl -a always,exit -F arch=b64 -S ptrace -S mount -S umount2 -S bpf -S memfd_create -S setns -S unshare -k tamper >/dev/null 2>&1
say "rule_tamper_rc=$?"
auditctl -w /tmp -p wa -k tmpw >/dev/null 2>&1
say "rule_tmp_watch_rc=$?"

# --- no daemon: where do records go? ----------------------------------------
dmesg -c >/dev/null 2>&1
say "nodaemon_exec_ms=$(three storm)"
say "nodaemon_kmsg_audit_lines=$(dmesg 2>/dev/null | grep -c 'audit')"
auditctl -s 2>&1 | grep -E '^(lost|backlog) ' | tr '\n' ' ' | sed 's/^/SPIKEB nodaemon_stat=/'; echo

# --- with a daemon ------------------------------------------------------------
mkdir -p /var/log/audit
auditd >/dev/null 2>&1
sleep 1
say "auditd_pid=$(pidof auditd)"
say "daemon_exec_ms=$(three storm)"
say "daemon_file_ms=$(three files)"
sleep 1
say "audit_log_lines=$(wc -l < /var/log/audit/audit.log 2>/dev/null)"
say "audit_log_execve_records=$(grep -c 'type=EXECVE' /var/log/audit/audit.log 2>/dev/null)"

# --- daemon stopped: does the workload stall? (backlog_wait_time 0) ----------
AP=$(pidof auditd)
kill -STOP "$AP"
say "stopped_daemon_exec_ms=$(three storm)"
kill -CONT "$AP"
auditctl -s 2>&1 | grep -E '^(lost|backlog|backlog_wait_time) ' | tr '\n' ' ' | sed 's/^/SPIKEB after_stop_stat=/'; echo

# --- immutable mode vs guest root ---------------------------------------------
auditctl -e 2 >/dev/null 2>&1; say "lock_rc=$?"
auditctl -D >/dev/null 2>&1; say "locked_delete_rules_rc=$?"
auditctl -e 0 >/dev/null 2>&1; say "locked_disable_rc=$?"
auditctl -a always,exit -F arch=b64 -S kill -k late >/dev/null 2>&1; say "locked_add_rule_rc=$?"
auditctl --backlog_wait_time 60000 >/dev/null 2>&1; say "locked_set_wait_rc=$?"
say "rules_after_lock=$(auditctl -l 2>/dev/null | grep -vc 'No rules')"

# --- hijack: kill the daemon, register another while locked -------------------
OLD=$(pidof auditd)
kill -9 "$OLD"; sleep 1
auditd >/dev/null 2>&1; sleep 1
NEW=$(pidof auditd)
say "hijack_old_pid=$OLD hijack_new_pid=${NEW:-none}"
auditctl -s 2>&1 | grep -E '^(enabled|pid) ' | tr '\n' ' ' | sed 's/^/SPIKEB after_hijack=/'; echo

# --- hardening surface (inputs to plan 4) -------------------------------------
[ -r /proc/kcore ] && say "kcore_readable=yes" || say "kcore_readable=no"
for k in kptr_restrict dmesg_restrict unprivileged_bpf_disabled perf_event_paranoid io_uring_disabled; do
  v=$(cat /proc/sys/kernel/$k 2>/dev/null) || v=absent
  say "sysctl_$k=${v:-absent}"
done
v=$(cat /proc/sys/vm/unprivileged_userfaultfd 2>/dev/null) || v=absent
say "sysctl_unprivileged_userfaultfd=${v:-absent}"
[ -e /dev/mem ] && say "devmem=present" || say "devmem=absent"
say "done"
