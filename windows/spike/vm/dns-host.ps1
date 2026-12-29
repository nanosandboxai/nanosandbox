# Two DNS queries (A, AAAA for example.net) back-to-back from one UDP socket on the host, 10 times.
function Q([uint16]$id, [uint16]$type) {
  $b = [Collections.Generic.List[byte]]::new()
  $b.AddRange([byte[]]@([byte]($id -shr 8), [byte]($id -band 255), 1, 0, 0, 1, 0, 0, 0, 0, 0, 0))
  foreach ($l in 'example','net') { $b.Add([byte]$l.Length); $b.AddRange([Text.Encoding]::ASCII.GetBytes($l)) }
  $b.AddRange([byte[]]@(0, 0, $type, 0, 1)); ,$b.ToArray()
}
foreach ($server in '1.1.1.1','8.8.8.8') {
 $got = 0
 foreach ($i in 1..10) {
  $u = New-Object Net.Sockets.UdpClient; $u.Client.ReceiveTimeout = 1500
  $u.Connect($server, 53)
  $a = Q (1000+$i) 1; $q = Q (2000+$i) 28
  [void]$u.Send($a, $a.Length); [void]$u.Send($q, $q.Length)
  $ep = New-Object Net.IPEndPoint([Net.IPAddress]::Any, 0); $n = 0
  try { while ($n -lt 2) { [void]$u.Receive([ref]$ep); $n++ } } catch {}
  $got += $n; $u.Close()
 }
 "HOST $server back-to-back A+AAAA: replies $got/20"
}
