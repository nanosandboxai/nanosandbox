echo "interfaces: $(ip -o link | cut -d: -f2 | tr '\n' ' ')"
grep -q nameserver /etc/resolv.conf || echo nameserver 1.1.1.1 > /etc/resolv.conf
echo "resolv: $(grep nameserver /etc/resolv.conf | tr '\n' ' ')"
wget -q -T 20 -O /tmp/page http://example.com/; echo "WGET_EXIT=$?"
echo "PAGE: $(head -c 300 /tmp/page | grep -o '<title>.*</title>')"
echo SPIKE_OK
