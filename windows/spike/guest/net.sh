echo "eth0: $(ip -4 addr show eth0 | grep inet)"
echo "route: $(ip route | head -2 | tr '\n' ';')"
echo "resolv: $(grep nameserver /etc/resolv.conf | tr '\n' ' ')"
wget -q -T 20 -O /tmp/page http://example.com/; echo "WGET_EXIT=$?"
echo "PAGE: $(head -c 300 /tmp/page | grep -o '<title>.*</title>')"
(while true; do printf 'HTTP/1.0 200 OK\r\nContent-Type: text/plain\r\n\r\nGUEST8080\n' | nc -l -p 8080; done) &
sleep 1; echo READY8080; echo SPIKE_OK; sleep 120
