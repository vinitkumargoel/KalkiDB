"""Many change streams that have much to read take turns with the other clients, and new connections are not closed for that."""
from lab import *
s, = replset(1, "--oplogSize", "4000")
c, bad = s.c, []
start = c.admin.command("ping")["operationTime"]
docs = [{"s": "x" * 50} for _ in range(2000)]
for i in range(150):
    c.t.other.insert_many([dict(d) for d in docs])
N, cur = 500, []
for i in range(N):
    w = Wire(s.port, 100)
    cur.append((w, w.run({"aggregate": f"quiet{i % 50}", "pipeline": [{"$changeStream": {"startAtOperationTime": start}}], "cursor": {"batchSize": 0}}, "t")["cursor"]["id"], i % 50))
for w, id_, k in cur:
    w.send({"getMore": Int64(id_), "collection": f"quiet{k}", "maxTimeMS": 60000, "$db": "t"})
pings, took, end = [Wire(s.port, 60) for _ in range(12)], [], time.monotonic() + 8
while time.monotonic() < end:
    for w in pings:
        t = time.monotonic()
        try:
            w.run({"ping": 1})
        except Exception as e:
            verdict(True, f"a new connection ended: {e!r}")
        took.append(time.monotonic() - t)
took.sort()
print(f"{len(took)} pings, median {took[len(took) // 2]:.3f} s, longest {took[-1]:.2f} s")
# and they do come to the end
c.t.quiet0.insert_one({"_id": "news"})
got = cur[0][0].recv()["cursor"]["nextBatch"]
if not got or got[0]["documentKey"]["_id"] != "news":
    bad.append(f"the first stream got {got}")
if took[len(took) // 2] > .2 or took[-1] > 1.5:
    bad.append(f"pings took {took[len(took) // 2]:.2f} s, and up to {took[-1]:.1f} s")
verdict(bad, "; ".join(bad) or "they take turns")
