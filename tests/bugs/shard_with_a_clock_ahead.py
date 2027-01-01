"""A shard whose clock was years ahead for a moment does not take the cluster with it: everything goes on once the clock is right."""
from lab import *
from common.shims import shim
from door_lab import check, done
if not sys.platform.startswith("linux"):
    skip("it puts a library between the server and the system, which works on Linux alone")
os.makedirs(HOME, exist_ok=True)
CLOCK = f"{HOME}/ahead"


def ahead(seconds):
    with open(CLOCK + ".new", "w") as o:
        o.write(str(seconds))
    os.replace(CLOCK + ".new", CLOCK)
    time.sleep(1.3)


class Jumps(Cluster):
    def _set(self, name, role):
        if name != "s1":
            return super()._set(name, role)
        s = self.servers[name] = Server(role, "--replSet", name, start=False)
        s.env = {"LD_PRELOAD": shim("clock"), "CLOCK": CLOCK}
        if not s.start():
            setup(s.log()[-1000:])
        s.name = name
        initiate([s], name)
        return s


ahead(0)
with Jumps(shards=2) as c:
    a = c.r.admin
    a.command("enableSharding", "t", primaryShard="s0")
    a.command("shardCollection", "t.c", key={"k": 1})
    a.command("split", "t.c", middle={"k": 0})
    a.command("moveChunk", "t.c", find={"k": 1}, to="s1")
    c.r.t.c.insert_many([{"k": -1}, {"k": 1}])
    stream = c.r.t.c.watch(max_await_time_ms=300)
    ahead(3 * 365 * 86400)
    attempt(c.r.t.c.insert_one, {"k": 5, "n": "ahead"}, )
    ahead(0)
    late = c.servers["s1"].run({"hello": 1})["lastWrite"]["opTime"]["ts"].time - time.time()
    check(late < 86400, f"the log of that shard is {late / 86400:.0f} days ahead")
    with c.r.start_session() as s:
        def both(s):
            c.r.t.c.insert_one({"k": -7}, session=s)
            c.r.t.c.insert_one({"k": 7}, session=s)
        said = attempt(lambda: s.with_transaction(both, max_commit_time_ms=10000)) if late < 86400 else "no use"
    check(said is None, f"a transaction over both shards works: {said}")
    said = attempt(a.command, "moveChunk", "t.c", find={"k": 1}, to="s0", maxTimeMS=30000)
    check(not isinstance(said, str), f"so does a move: {str(said)[:150]}")
    attempt(c.r.t.c.insert_one, {"k": 8, "n": "last"})
    seen = until(lambda: isinstance(e := attempt(stream.try_next), dict) and e["fullDocument"].get("n") == "last", 20, 0)
    check(seen, "and the change stream goes on")
done()
