wget -S -T 15 -O /tmp/o http://104.20.23.154/ 2>&1 | head -2 | tr '\n' ' '; echo " <- WGET_BY_IP_1"
wget -S -T 15 -O /tmp/o http://104.20.23.154/ 2>&1 | head -2 | tr '\n' ' '; echo " <- WGET_BY_IP_2"
echo nameserver 1.1.1.1 > /etc/resolv.conf
nslookup example.com 2>&1 | grep -A1 Name | tr '\n' ' '; echo " <- DNS"
wget -S -T 15 -O /tmp/o http://example.com/ 2>&1 | head -2 | tr '\n' ' '; echo " <- WGET_BY_NAME"
wget -S -T 15 -O /tmp/o http://104.20.23.154/ 2>&1 | head -2 | tr '\n' ' '; echo " <- WGET_BY_IP_AFTER_DNS"
echo SPIKE_OK
