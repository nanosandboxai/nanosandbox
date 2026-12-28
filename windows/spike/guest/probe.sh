# WIN-72: answer every console input line with the guest wall clock.
# The clock is read through the adjtimex syscall: this busybox `date` has no
# %N support (prints "1797022103."), which truncates to whole seconds.
echo "CLOCKSOURCE: $(cat /sys/devices/system/clocksource/clocksource0/current_clocksource)"
stty -echo 2>/dev/null
while read -r _; do
  echo "PROBE $(adjtimex | awk '/tv_sec/{s=$NF} /tv_usec/{u=$NF} END{printf "%d.%06d", s, u}')"
done
