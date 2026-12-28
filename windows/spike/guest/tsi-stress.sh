# WIN-70: DNS (UDP) then TCP through TSI, 20 sequential rounds, then mixed parallel UDP/TCP.
echo nameserver 1.1.1.1 > /etc/resolv.conf
ok=0
for i in $(seq 1 20); do
  if nslookup example.com >/dev/null 2>&1 && wget -q -T 15 -O /tmp/o http://example.com/ && grep -q 'Example Domain' /tmp/o; then
    ok=$((ok+1))
  else
    echo "SEQ_FAIL round $i"
  fi
done
echo "SEQ_RESULT nslookup+wget ok=$ok/20"
worker() {
  w=$1; good=0
  for r in $(seq 1 10); do
    for n in example.com example.org iana.org; do nslookup $n >/dev/null 2>&1 && good=$((good+1)); done
    wget -q -T 15 -O /tmp/w$w http://example.com/ && good=$((good+1))
    # busybox nc quits at stdin EOF, so keep stdin open until the reply is in.
    (printf 'GET / HTTP/1.0\r\nHost: example.org\r\n\r\n'; sleep 3) | nc -w 10 example.org 80 2>/dev/null | head -1 | grep -q 'HTTP/1' && good=$((good+1))
  done
  echo "WORKER $w ok=$good/50"
}
for w in 1 2 3 4 5 6; do worker $w & done
wait
echo SPIKE_OK
