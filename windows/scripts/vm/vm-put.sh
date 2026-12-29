#!/usr/bin/env bash
# Copy local files to the Windows test VM through run-command (no storage
# account, no push). Each file travels gzip-compressed and base64-encoded,
# split into chunks of ~2.5 MB of base64 (one run-command call each; 2.9 MB
# was tested to work), and is
# checked with SHA-256 on arrival.
#
# Usage: vm-put.sh <local-file> <'C:\remote\path'> [<local-file> <remote> ...]
# Small text files (scripts, sources) take one call. Large binaries take one
# call per ~2.5 MB of base64 (~1.8 MB compressed).
set -euo pipefail
. "$(dirname "$0")/_common.sh"
CHUNK=${VM_PUT_CHUNK:-2500000}
[ $# -ge 2 ] && [ $(( $# % 2 )) -eq 0 ] || { echo "usage: vm-put.sh <local> <remote> [...]" >&2; exit 2; }
D=$(mktemp -d); trap 'rm -rf "$D"' EXIT
ps_quote() { printf "'%s'" "${1//\'/\'\'}"; }
# Pack all small files into one call when possible.
batch="$D/batch.ps1"; : > "$batch"; batch_size=0
flush() {
  [ -s "$batch" ] || return 0
  { echo "\$ErrorActionPreference = 'Stop'"; cat "$D/fn.ps1" "$batch"; } > "$D/run.ps1"
  vm_run_ps "$D/run.ps1"; : > "$batch"; batch_size=0
}
cat > "$D/fn.ps1" <<'PS'
function Put($path, $part, $last, $b64, $sha) {
  New-Item -ItemType Directory -Force (Split-Path $path) | Out-Null
  $gz = "$path.gz.part"
  if ($part -eq 0) { Remove-Item -Force -ErrorAction SilentlyContinue $gz }
  $bytes = [Convert]::FromBase64String($b64)
  $fs = [IO.File]::Open($gz, 'Append'); $fs.Write($bytes, 0, $bytes.Length); $fs.Close()
  if ($last) {
    $in = [IO.File]::OpenRead($gz)
    $z = New-Object IO.Compression.GZipStream($in, [IO.Compression.CompressionMode]::Decompress)
    $out = [IO.File]::Create($path); $z.CopyTo($out); $out.Close(); $z.Close(); $in.Close()
    Remove-Item -Force $gz
    $h = (Get-FileHash -Algorithm SHA256 $path).Hash.ToLower()
    if ($h -ne $sha) { throw "sha256 mismatch for $path" }
    "PUT $path ok ($((Get-Item $path).Length) bytes)"
  } else { "PUT $path part $part" }
}
PS
while [ $# -gt 0 ]; do
  src=$1; dst=$2; shift 2
  sha=$(shasum -a 256 "$src" | cut -d' ' -f1)
  gzip -9 -c "$src" | base64 | tr -d '\n' > "$D/b64"
  size=$(wc -c < "$D/b64" | tr -d ' ')
  if [ "$size" -le "$CHUNK" ]; then
    if [ $((batch_size + size)) -gt "$CHUNK" ]; then flush; fi
    echo "Put $(ps_quote "$dst") 0 \$true '$(cat "$D/b64")' '$sha'" >> "$batch"
    batch_size=$((batch_size + size))
  else
    flush
    n=$(( (size + CHUNK - 1) / CHUNK ))
    for ((i = 0; i < n; i++)); do
      last='$false'; [ $i -eq $((n - 1)) ] && last='$true'
      part=$(dd if="$D/b64" bs="$CHUNK" skip=$i count=1 2>/dev/null)
      echo "Put $(ps_quote "$dst") $i $last '$part' '$sha'" > "$batch"
      echo "[$src] chunk $((i + 1))/$n" >&2
      flush
    done
  fi
done
flush
