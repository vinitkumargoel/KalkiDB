"""The branches of a $facet share the memory for commands, and what transactions have yet to write counts as well: too much is refused, and the server stays small."""
from lab import *

s = Server("--memoryLimit", "256MB", "--replSet", "rs0")
initiate([s])
bad = []
c = lambda: pymongo.MongoClient("127.0.0.1", s.port, directConnection=True, retryWrites=False, socketTimeoutMS=100000)
db = s.c.t
db.small.insert_many([{"u": (i * 7919) % 20011, "p": "x" * 1000} for i in range(20000)])


def now():
    """What the process has for itself, in MB."""
    return next(int(l.split()[1]) >> 10 for l in open(f"/proc/{s.p.pid}/status") if l.startswith("RssAnon"))


most, over = [0], threading.Event()
def watch():
    while not over.is_set() and s.p.poll() is None:
        try:
            most[0] = max(most[0], now())
        except (OSError, StopIteration):
            pass
        time.sleep(.01)
threading.Thread(target=watch, daemon=True).start()
before = now()
said = attempt(lambda: list(db.small.aggregate([{"$facet": {f"f{i}": [{"$sort": {"u": 1}}, {"$count": "n"}] for i in range(100)}}, {"$count": "n"}], maxTimeMS=60000)))
print(f"100 branches: {before} MB before, {most[0]} MB at most:", str(said)[:150])
if most[0] - before > 300:
    bad.append(f"branches take {most[0] - before} MB")
most[0] = 0


def much(i, out):
    k = c()
    try:
        with k.start_session() as x, x.start_transaction():
            for n in range(0, 100000, 20000):
                k.t[f"c{i}"].insert_many([{"a": j} for j in range(n, n + 20000)], session=x)
        out.append("ok")
    except pymongo.errors.PyMongoError as e:
        out.append(str(e)[:80])


for i in range(16):
    db.create_collection(f"c{i}")
before, out = now(), []
ts = [threading.Thread(target=much, args=(i, out)) for i in range(16)]
[t.start() for t in ts]
[t.join() for t in ts]
over.set()
print(f"16 transactions: {before} MB before, {most[0]} MB at most:", {x: out.count(x) for x in out})
if most[0] > 450:
    bad.append(f"transactions bring it to {most[0]} MB")
for x in out:
    if x != "ok" and "memory" not in x and "large" not in x:
        bad.append(x)
verdict(bool(bad), "; ".join(bad)[:400] if bad else "it stays small")
