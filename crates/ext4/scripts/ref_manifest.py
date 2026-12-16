"""Independent reference: apply OCI layers in order (whiteouts, opaque dirs,
hard links) in memory with Python's tarfile and print the manifest in the
nanosb-ext4 format. usage: python3 -I ref_manifest.py layer...  """
import hashlib, subprocess, sys, tarfile

def esc(b):
    return "".join(chr(c) if 0x21 <= c <= 0x7e and c != 0x5c else "\\x%02x" % c for c in b)

def comps(name):
    out = []
    for c in name.encode("utf-8", "surrogateescape").split(b"/"):
        if c in (b"", b"."):
            continue
        if c == b"..":
            raise SystemExit("path escapes root: %r" % name)
        out.append(c)
    return out

objs = []
def mkdir(meta, layer):
    return {"dir": True, "meta": meta, "children": {}, "layer": layer}

root = mkdir({"mode": 0o755, "uid": 0, "gid": 0, "xattrs": []}, 0)

def ensure(cs, layer):
    cur = root
    for c in cs:
        n = cur["children"].get(c)
        if n is None or not n["dir"]:
            n = mkdir({"mode": 0o755, "uid": 0, "gid": 0, "xattrs": []}, layer)
            cur["children"][c] = n
        else:
            n["layer"] = layer
        cur = n
    return cur

def lookup(cs):
    cur = root
    for c in cs:
        if not cur["dir"]:
            return None
        cur = cur["children"].get(c)
        if cur is None:
            return None
    return cur

def prune(d, layer):
    for k in list(d["children"]):
        n = d["children"][k]
        if n["layer"] < layer:
            del d["children"][k]
        elif n["dir"]:
            prune(n, layer)

def meta_of(ti):
    xs = []
    for k, v in ti.pax_headers.items():
        if k.startswith("SCHILY.xattr."):
            xs.append((k[len("SCHILY.xattr."):].encode("utf-8", "surrogateescape"),
                       v.encode("utf-8", "surrogateescape")))
    return {"mode": ti.mode & 0o7777, "uid": ti.uid, "gid": ti.gid, "xattrs": xs}

def open_layer(path):
    with open(path, "rb") as f:
        magic = f.read(4)
    if magic == b"\x28\xb5\x2f\xfd":
        p = subprocess.Popen(["zstd", "-dc", path], stdout=subprocess.PIPE)
        return tarfile.open(fileobj=p.stdout, mode="r|")
    return tarfile.open(path, mode="r|*")

for layer, path in enumerate(sys.argv[1:], start=1):
    tf = open_layer(path)
    for ti in tf:
        cs = comps(ti.name)
        if not cs:
            if ti.isdir():
                root["meta"] = meta_of(ti)
            continue
        parent, last = cs[:-1], cs[-1]
        if last == b".wh..wh..opq":
            prune(ensure(parent, layer), layer)
            continue
        if last.startswith(b".wh."):
            t = last[4:]
            if not t or t.startswith(b".wh."):
                continue
            d = lookup(parent)
            if d is not None and d["dir"]:
                d["children"].pop(t, None)
            continue
        if ti.isdir():
            d = ensure(parent, layer)
            n = d["children"].get(last)
            if n is not None and n["dir"]:
                n["meta"] = meta_of(ti); n["layer"] = layer
            else:
                d["children"][last] = mkdir(meta_of(ti), layer)
            continue
        if ti.islnk():
            t = lookup(comps(ti.linkname))
            if t is None or t["dir"]:
                raise SystemExit("bad hardlink %s -> %s" % (ti.name, ti.linkname))
            d = ensure(parent, layer)
            d["children"][last] = {"dir": False, "obj": t["obj"], "layer": layer}
            continue
        m = meta_of(ti)
        if ti.isreg():
            h = hashlib.sha256(); size = 0
            f = tf.extractfile(ti)
            while True:
                b = f.read(1 << 20)
                if not b: break
                h.update(b); size += len(b)
            o = dict(m, kind="f", size=size, sha=h.hexdigest(), target=None)
        elif ti.issym():
            t = ti.linkname.encode("utf-8", "surrogateescape")
            o = dict(m, kind="l", size=len(t), sha=None, target=esc(t))
        elif ti.ischr() or ti.isblk():
            o = dict(m, kind="c" if ti.ischr() else "b", size=0, sha=None,
                     target="%d,%d" % (ti.devmajor, ti.devminor))
        elif ti.isfifo():
            o = dict(m, kind="p", size=0, sha=None, target=None)
        else:
            raise SystemExit("unsupported member %s type %r" % (ti.name, ti.type))
        objs.append(o)
        d = ensure(parent, layer)
        d["children"][last] = {"dir": False, "obj": len(objs) - 1, "layer": layer}

lines = []
nlink = {}
def walk(d, prefix, visit):
    for k, n in d["children"].items():
        p = prefix + b"/" + k
        visit(p, n)
        if n["dir"]:
            walk(n, p, visit)
def count(p, n):
    if not n["dir"]:
        nlink[n["obj"]] = nlink.get(n["obj"], 0) + 1
walk(root, b"", count)
def xs(meta):
    if not meta["xattrs"]:
        return "-"
    return ",".join("%s=%s" % (esc(k), v.hex()) for k, v in sorted(meta["xattrs"]))
def emit(p, n):
    if n["dir"]:
        m = n["meta"]
        lines.append((p, "%s d %04o %d %d - - - - %s" % (esc(p), m["mode"], m["uid"], m["gid"], xs(m))))
    else:
        o = objs[n["obj"]]
        lines.append((p, "%s %s %04o %d %d %d %d %s %s %s" % (
            esc(p), o["kind"], o["mode"], o["uid"], o["gid"], nlink[n["obj"]], o["size"],
            o["sha"] or "-", o["target"] or "-", xs(o))))
emit(b"/", root)
walk(root, b"", emit)
for _, l in sorted(lines):
    print(l)
