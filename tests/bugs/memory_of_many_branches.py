"""The branches of a $facet share the memory for commands, and what transactions have yet to write counts as well: too much is refused, and the system
has no reason to end a server with little memory. Needs root and control groups, as containers have."""
from lab import *

LIMIT = 256 << 20
new = os.path.exists("/sys/fs/cgroup/cgroup.controllers")
group = ("/sys/fs/cgroup" if new else "/sys/fs/cgroup/memory") + f"/kalkidb-{os.getpid()}"
try:
    os.mkdir(group)
    with open(group + ("/memory.max" if new else "/memory.limit_in_bytes"), "w") as f:
        f.write(str(LIMIT))
except OSError as e:
    skip(f"no control group can be made: {e}")
s = Server("--replSet", "rs0", start=False)
s.wrap = ["sh", "-c", f'echo $$ > {group}/cgroup.procs; exec "$@"', "sh"]
if not s.start():
    setup(s.log()[-500:])
if "256 MB of memory" not in s.log():
    print("the server does not say that it has 256 MB:", s.log()[-300:])
initiate([s])
bad = []
c = lambda: pymongo.MongoClient("127.0.0.1", s.port, directConnection=True, retryWrites=False, socketTimeoutMS=100000)
db = s.c.t
db.small.insert_many([{"u": (i * 7919) % 20011, "p": "x" * 1000} for i in range(8000)])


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
said = attempt(lambda: list(db.small.aggregate([{"$facet": {f"f{i}": [{"$sort": {"u": 1}}, {"$count": "n"}] for i in range(1000)}}, {"$count": "n"}], maxTimeMS=60000)))
print(f"1000 branches: {before} MB before, {most[0]} MB at most:", str(said)[:150])
if s.p.poll() is not None:
    verdict(True, "the system ended the server during a $facet")
most[0] = 0


def much(i, out):
    k = c()
    try:
        with k.start_session() as x, x.start_transaction():
            for n in range(0, 100000, 20000):
                k.t[f"c{i}"].insert_many([{"a": j} for j in range(n, n + 20000)], session=x)
        out.append("ok")
    except pymongo.errors.PyMongoError as e:
        code = e.details["writeErrors"][0]["code"] if isinstance(e, pymongo.errors.BulkWriteError) else getattr(e, "code", None)
        out.append("refused: too little memory" if code == 292 else f"{type(e).__name__} {code}: {str(e)[:80]}")


for i in range(32):
    db.create_collection(f"c{i}")
if not until(lambda: now() < 120, 20, .2):   # what the branches had goes back to the system
    bad.append(f"{now()} MB stay with a server that has nothing to do")
before, out = now(), []
ts = [threading.Thread(target=much, args=(i, out)) for i in range(32)]
[t.start() for t in ts]
[t.join() for t in ts]
over.set()
print(f"32 transactions: {before} MB before, {most[0]} MB at most:", {x: out.count(x) for x in out})
if s.p.poll() is not None:
    bad.append("the system ended the server during the transactions")
for x in out:
    if x != "ok" and "memory" not in x and "large" not in x:
        bad.append(x)
s.kill()
try:
    os.rmdir(group)
except OSError:
    pass
verdict(bool(bad), "; ".join(bad)[:400] if bad else "what is too much is refused")
