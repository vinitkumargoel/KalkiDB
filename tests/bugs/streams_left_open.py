"""What change streams hold while nobody reads on counts, and there can't be any number of them."""
from lab import *
s, = replset(1, "--memoryLimit", "512")
c = s.c
start = c.admin.command("ping")["operationTime"]
c.t.a.insert_many([{"s": "x" * 200} for _ in range(2000)])
live = c.t.a.watch(max_await_time_ms=200)
live.try_next()
before, w = s.memory(), Wire(s.port, 60)
opened = 0
end = time.monotonic() + 25
while opened < 6000 and time.monotonic() < end:
    r = w.run({"aggregate": "a", "pipeline": [{"$changeStream": {"startAtOperationTime": start}}], "cursor": {"batchSize": 1}}, "t")
    if not r["ok"]:
        print(r)
        break
    opened += 1
    if opened % 100 == 0:
        live.try_next()
grew = s.memory() - before
n = c.admin.command("serverStatus")["metrics"]["cursor"]["open"]["total"]
print(f"{opened} opened, {n} are left, {grew:.0f} MB more")
c.t.a.insert_one({"_id": "news"})
got = None
for _ in range(20):
    got = got or live.try_next()
bad = []
if grew > 330:
    bad.append(f"{opened} streams took {grew:.0f} MB")
if not got or got["documentKey"]["_id"] != "news":
    bad.append("the stream that was read all the time ended or missed something")
verdict(bad, "; ".join(bad) or "they are bounded")
