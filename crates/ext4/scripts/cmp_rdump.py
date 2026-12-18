"""Compare a debugfs rdump tree against a reference manifest: type, content
sha256/size of regular files, symlink targets, permission bits (no owners,
since rdump as non-root cannot chown)."""
import hashlib, os, stat, sys
root, man = sys.argv[1], sys.argv[2]
def esc(b):
    return "".join(chr(c) if 0x21 <= c <= 0x7e and c != 0x5c else "\\x%02x" % c for c in b)
seen = {}
rootb = os.fsencode(root)
for dp, dns, fns in os.walk(rootb):
    for n in dns + fns:
        p = os.path.join(dp, n); rel = p[len(rootb):]
        if rel == b"/lost+found": continue
        st = os.lstat(p)
        if stat.S_ISDIR(st.st_mode): seen[esc(rel)] = ("d", None, None)
        elif stat.S_ISLNK(st.st_mode): seen[esc(rel)] = ("l", None, esc(os.readlink(p)))
        elif stat.S_ISREG(st.st_mode):
            h = hashlib.sha256(open(p, "rb").read()).hexdigest()
            seen[esc(rel)] = ("f", "%04o" % (st.st_mode & 0o7777), h)
        else: seen[esc(rel)] = ("?", None, None)
bad = 0; n = 0
for line in open(man):
    f = line.split(" ")
    path, kind, mode, sha, target = f[0], f[1], f[2], f[7], f[8]
    if path == "/": continue
    n += 1
    got = seen.pop(path, None)
    if got is None: print("MISSING", path); bad += 1; continue
    if kind == "f" and (got[0] != "f" or got[2] != sha or got[1] != mode):
        print("DIFF", path, got, mode, sha); bad += 1
    elif kind == "l" and (got[0] != "l" or got[2] != target):
        print("DIFF", path, got, target); bad += 1
    elif kind == "d" and got[0] != "d":
        print("DIFF", path, got); bad += 1
for p in seen: print("EXTRA", p); bad += 1
print("checked %d entries, %d mismatches" % (n, bad))
