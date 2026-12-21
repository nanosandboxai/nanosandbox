# handles (labels, label selector, paginated list) and ephemeral (removed when it
# stops) against the installed helper. NANOSB_HELPER_SOCKET, NSB_SDK_PY as in hello.py.
import os, sys, time
sys.path.insert(0, os.environ["NSB_SDK_PY"])
from nanosandbox.client import SandboxClient, SandboxBuilder, NanosbError

c = SandboxClient.connect(os.environ["NANOSB_HELPER_SOCKET"])
fails = []
def check(name, ok, detail=""):
    print(("PASS " if ok else "FAIL ") + name + (f"  [{detail}]" if detail else ""))
    if not ok:
        fails.append(name)

names = [f"v-h{i}-{os.getpid() % 10000}" for i in range(2)]
sbs = []
for i, n in enumerate(names):
    b = SandboxBuilder("alpine:latest", name=n, memory_mb=512, command="sleep", command_args=["100000"])
    b.labels = {"team": "verify", "idx": str(i)}
    b.ephemeral = (i == 0)
    sbs.append(c.create_with(b))
info = c.get(names[0])
check("labels returned by get", info.get("labels", {}).get("team") == "verify", info.get("labels"))
check("ephemeral flag returned by get", info.get("ephemeral") is True, info.get("ephemeral"))
sel = [s["name"] for s in c.list(all=True, label="team=verify")]
check("label selector team=verify lists both", all(n in sel for n in names), sel)
sel1 = [s["name"] for s in c.list(all=True, label="idx=1")]
check("label selector idx=1 lists one", sel1 == [names[1]], sel1)
none = c.list(all=True, label="team=nobody")
check("label selector team=nobody lists none", none == [], none)
p1 = c.list_page(limit=1, label="team=verify")
cur = p1.get("next_cursor") or p1.get("cursor")
check("page 1 of 2 has one entry and a cursor", len(p1["sandboxes"]) == 1 and bool(cur), p1)
p2 = c.list_page(limit=1, cursor=cur, label="team=verify")
both = {p1["sandboxes"][0]["name"], p2["sandboxes"][0]["name"]} if p2["sandboxes"] else set()
check("page 2 returns the other sandbox", both == set(names), p2)
# ephemeral: stopping removes it; the non-ephemeral one stays listed as stopped.
for sb in sbs:
    sb.stop(True)
deadline = time.time() + 60
gone = False
while time.time() < deadline:
    try:
        c.get(names[0])
    except NanosbError as e:
        gone = e.code == "not_found"
        if gone:
            break
    time.sleep(1)
check("ephemeral sandbox removed after stop", gone)
st = c.get(names[1]).get("state")
check("non-ephemeral sandbox kept (stopped)", st == "stopped", st)
sbs[1].remove(True)
print("CAPS_FAILS=%d" % len(fails))
sys.exit(1 if fails else 0)
