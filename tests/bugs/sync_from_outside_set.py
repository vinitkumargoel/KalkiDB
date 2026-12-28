"""replSetSyncFrom on a member that is not in its configuration (its port has changed) must be refused and must not panic."""
from lab import *
a, b = replset(2)
b.stop()
c = Server("--replSet", "rs0", dir=b.dir)   # the same data on another port
print("replSetGetStatus:", c.run({"replSetGetStatus": 1}).get("errmsg"))
r = c.run({"replSetSyncFrom": f"127.0.0.1:{a.port}"}); print("replSetSyncFrom:", r.get("code"), r.get("errmsg"))
try: h = c.run({"hello": 1}, timeout=5); print("hello:", h.get("ok"), h.get("errmsg"))
except (Lost, OSError) as e: h = {}; print("hello:", type(e).__name__)
verdict(h.get("ok") != 1 or "panicked" in c.log(), "hello after replSetSyncFrom: " + str(h.get("errmsg", h.get("ok"))))
