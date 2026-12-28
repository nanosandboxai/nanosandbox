printf 'GET / HTTP/1.0\r\nHost: example.com\r\n\r\n' | nc -w 10 104.20.23.154 80 | head -1; echo "NC_BY_IP_EXIT=$?"
echo nameserver 1.1.1.1 > /etc/resolv.conf
wget -q -T 20 -O /tmp/page http://example.com/; echo "WGET_EXIT=$?"
echo SPIKE_OK
