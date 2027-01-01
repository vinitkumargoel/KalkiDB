"""A change stream that does much with each event leaves other clients alone, is listed while it does, and can be ended."""
from lab import *
s, = replset(1)
c, bad = s.c, []
busy = {"$addFields": {"x": {"$reduce": {"input": {"$range": [0, 2000000]}, "initialValue": 0, "in": {"$add": ["$$value", "$$this"]}}}}}
streams = [c.t[f"q{i}"].watch([busy], max_await_time_ms=100) for i in range(3)]
[st.try_next() for st in streams]
stop, worst = threading.Event(), []


def ping(w):
    m = 0
    while not stop.is_set():
        t = time.monotonic()
        w.run({"ping": 1})
        m = max(m, time.monotonic() - t)
        time.sleep(.01)
    worst.append(m)


pings = [threading.Thread(target=ping, args=(Wire(s.port, 60),)) for _ in range(24)]
[p.start() for p in pings]
for i in range(len(streams)):
    c.t[f"q{i}"].insert_many([{"a": 1} for _ in range(40)])
reads = [threading.Thread(target=attempt, args=(st.try_next,), daemon=True) for st in streams]
[r.start() for r in reads]
time.sleep(1)
ops = [o for o in s.run({"currentOp": 1}, timeout=60)["inprog"] if o.get("op") == "getmore"]
print(len(ops), "of them are listed")
if len(ops) < len(streams):
    bad.append(f"{len(ops)} of {len(streams)} are listed")
for o in ops:
    s.run({"killOp": 1, "op": o["opid"]})
t = time.monotonic()
[r.join(40) for r in reads]
if time.monotonic() - t > 5:
    bad.append(f"they went on for {time.monotonic() - t:.0f} s after killOp")
stop.set()
[p.join() for p in pings]
print("longest pings", sorted(round(x, 2) for x in worst)[-5:])
if max(worst) > 2:
    bad.append(f"a ping took {max(worst):.1f} s")
verdict(bad, "; ".join(bad) or "the others did not notice")
