"""A retryable update gives a document the shard key of another shard, the clocks leap ahead, and the same statement comes again: it is not done twice."""
from bson import Int64
from lab import *
from common.shims import shim
from door_lab import check, done

if not sys.platform.startswith("linux"):
    skip("it puts a library between the server and the system, which works on Linux alone")
CLOCK = f"{servers.folder()}/clock"


def leap(s):
    with open(CLOCK + ".new", "w") as f:
        f.write(str(s))
    os.replace(CLOCK + ".new", CLOCK)


leap(0)
os.environ.update(LD_PRELOAD=shim("clock"), CLOCK=CLOCK)
with Cluster(2, 2) as c:
    a = c.r.admin
    a.command("enableSharding", "t", primaryShard="s0")
    a.command("shardCollection", "t.c", key={"k": 1})
    a.command("split", "t.c", middle={"k": 50})
    a.command("moveChunk", "t.c", find={"k": 70}, to="s1")
    c.r.t.c.insert_one({"_id": 1, "k": 10, "n": 0})
    again = {"update": "c", "updates": [{"q": {"_id": 1}, "u": {"$set": {"k": 80}, "$inc": {"n": 1}}}], "lsid": lsid(), "txnNumber": Int64(1)}
    first = c.servers["router0"].run(again, "t")
    check(first.get("nModified") == 1 and c.r.t.c.find_one()["k"] == 80, f"it moves: {first}")
    for ahead in (2400, 86400):
        leap(ahead)
        time.sleep(63)   # (the notes of such statements are looked through once a minute)
        r = c.servers["router1"].run(again, "t")
        d = c.r.t.c.find_one()
        check(r.get("n") == 1 and d["n"] == 1, f"{ahead} s later by the clock it is known: {d} {r.get('n')}")
done()
