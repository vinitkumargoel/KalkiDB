"""replSetResizeOplog takes sizes that become an oplog of 0 bytes. MongoDB's limits are 990 to 2^50 bytes in megabytes (1 PB)."""
import sys
from _c6 import *
a, = replset(sys.argv[1], 1); bad = []
for n in (float("nan"), float(1 << 44), 1e300):
    r = a.run({"replSetResizeOplog": 1, "size": n}); print(n, r.get("ok"), r.get("errmsg"))
    if r.get("ok") == 1: bad.append(n)
verdict(bad, f"sizes taken: {bad}")
