"""replSetResizeOplog must refuse sizes that are no size: not a number, or more than MongoDB's 2^30 MB (1 PB)."""
from lab import *
a, = replset(1); bad = []
for n in (float("nan"), float(1 << 44), 1e300):
    r = a.run({"replSetResizeOplog": 1, "size": n}); print(n, r.get("ok"), r.get("errmsg"))
    if r.get("ok") == 1: bad.append(n)
verdict(bad, f"sizes taken: {bad}")
