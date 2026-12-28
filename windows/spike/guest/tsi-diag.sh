echo nameserver 1.1.1.1 > /etc/resolv.conf
t() { s=$(cut -d' ' -f1 /proc/uptime); "$@" > /tmp/o 2>&1; rc=$?; echo "$1 $2 $3 rc=$rc dt=$(awk -v a=$s -v b=$(cut -d' ' -f1 /proc/uptime) 'BEGIN{print b-a}')"; }
t nslookup -type=a example.com
t nslookup -type=aaaa example.com
echo MARK_BOTH
t nslookup example.net
echo SPIKE_OK
