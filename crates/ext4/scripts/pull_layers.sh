#!/bin/bash
# usage: pull_layers.sh <repo> <tag> <outdir>   (linux/amd64 layers, in order)
# Download the linux/amd64 layer blobs of library/<repo>:<tag> from Docker Hub
# (anonymous token) and print "file sha256 expected-digest" per layer.
set -euo pipefail
repo=$1; tag=$2; out=$3
mkdir -p "$out"
tok=$(curl -fsS "https://auth.docker.io/token?service=registry.docker.io&scope=repository:library/$repo:pull" | python3 -I -c 'import sys,json;print(json.load(sys.stdin)["token"])')
acc='application/vnd.oci.image.index.v1+json,application/vnd.docker.distribution.manifest.list.v2+json,application/vnd.oci.image.manifest.v1+json,application/vnd.docker.distribution.manifest.v2+json'
curl -fsS -H "Authorization: Bearer $tok" -H "Accept: $acc" "https://registry-1.docker.io/v2/library/$repo/manifests/$tag" > "$out/index.json"
digest=$(python3 -I -c 'import sys,json
d=json.load(open(sys.argv[1]))
for m in d.get("manifests",[]):
    p=m.get("platform",{})
    if p.get("os")=="linux" and p.get("architecture")=="amd64" and not p.get("variant"):
        print(m["digest"]); break' "$out/index.json")
curl -fsS -H "Authorization: Bearer $tok" -H "Accept: $acc" "https://registry-1.docker.io/v2/library/$repo/manifests/$digest" > "$out/manifest.json"
i=0
for l in $(python3 -I -c 'import sys,json
for l in json.load(open(sys.argv[1]))["layers"]: print(l["digest"])' "$out/manifest.json"); do
  i=$((i+1))
  f="$out/layer$i.blob"
  curl -fsSL -H "Authorization: Bearer $tok" "https://registry-1.docker.io/v2/library/$repo/blobs/$l" -o "$f"
  echo "$f $(shasum -a 256 "$f" | cut -c1-64) ${l#sha256:}"
done
