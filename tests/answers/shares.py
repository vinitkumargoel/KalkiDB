#!/usr/bin/env python3
"""Many large sorts and groups at once on a server with little memory: each must get its answer, by going to disk sooner than it would alone,
and the server must stay within its memory, also when the indexes have taken what they may.
usage: shares.py <server binary> <free port> [seed]    Needs root: the server sees a memory limit that is made up, in a mount namespace of its own."""
import os, random, sys, threading, time
from pymongo.errors import BulkWriteError, OperationFailure
sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
from common.servers import Server, home

exe, port, seed = sys.argv[1], int(sys.argv[2]), int(sys.argv[3]) if len(sys.argv) > 3 else random.randrange(1 << 30)
R = random.Random(seed); MB = 384; N = 60000; PAD = "x" * 1000
LIMITS = [f for f in ("/sys/fs/cgroup/memory.max", "/sys/fs/cgroup/memory/memory.limit_in_bytes") if os.path.exists(f)]
if not LIMITS: sys.exit("shares: there is no memory limit to replace here (needs cgroups)")
made_up = home() + "/max"; open(made_up, "w").write(str(MB << 20))

def start(*more):
    s = Server(exe, *more, port=port, dir=home() + "/data", wrap=["unshare", "-m", "sh", "-c", 'm=$1; f=$2; shift 2; mount --bind "$m" "$f" && exec "$@"', "sh", made_up, LIMITS[0]])
    return s, s.client(maxPoolSize=None)
def own(): return s.memory("RssAnon")
SORT = [{"$set": {"q": {"$add": ["$k", 1]}}}, {"$sort": {"q": 1}}, {"$group": {"_id": None, "n": {"$sum": 1}, "first": {"$first": "$q"}, "last": {"$last": "$q"}, "size": {"$sum": {"$strLenCP": "$s"}}}}]
GROUP = [{"$group": {"_id": "$k", "s": {"$push": "$s"}}}, {"$group": {"_id": None, "n": {"$sum": 1}, "first": {"$min": "$_id"}, "last": {"$max": "$_id"}, "size": {"$sum": {"$strLenCP": {"$first": "$s"}}}}}]
def sort(): assert list(c.t.c.aggregate(SORT)) == [{"_id": None, "n": N, "first": 1, "last": N, "size": N * 1000}], "$sort"
def group(): assert list(c.t.c.aggregate(GROUP)) == [{"_id": None, "n": N, "first": 0, "last": N - 1, "size": N * 1000}], "$group"
def find(): assert [d["k"] for d in c.t.c.find({}, {"_id": 0, "k": 1}).sort("k", -1).batch_size(20000)] == list(range(N))[::-1], "find"
def huge():
    """One group cannot go to disk: it is refused, and no other command may suffer for it."""
    try: list(c.t.c.aggregate([{"$group": {"_id": None, "s": {"$push": {"$concat": ["$s"] * 4}}}}, {"$project": {"n": {"$size": "$s"}}}]))
    except OperationFailure as e: assert e.code in (146, 292), e; return
    assert 0, "240 MB in one group fitted"
def together(what):
    """Runs all at the same time. Gives the most memory the server had meanwhile."""
    failed, most = [], 0
    def one(f):
        try: f()
        except BaseException as e: failed.append((f.__name__, repr(e)[:300]))
    all = [threading.Thread(target=one, args=(f,)) for f in what]
    for t in all: t.start()
    while any(t.is_alive() for t in all): most = max(most, own()); time.sleep(.01)
    assert not failed, (len(failed), "of", len(what), failed[:3]); return most
s, c = start()
try:
    order = list(range(N)); R.shuffle(order)
    for i in range(0, N, 10000): c.t.c.insert_many([{"_id": i + j, "k": k, "s": PAD} for j, k in enumerate(order[i:i + 10000])])
    peaks = {}
    for name, what in (("sorts", [sort] * 24), ("groups", [group] * 24), ("finds", [find] * 12), ("mixed", [sort, group, find] * 8), ("beside one that cannot", [sort, group] * 6 + [huge])):
        what = what[:]; R.shuffle(what); peaks[name] = together(what); assert peaks[name] < (MB if huge in what else MB * 3 // 4), (name, peaks)  # one accumulator may take 100 MB, and twice that while it grows
    # those that come later take from the ones that run
    late = [lambda f=f, s=R.random(): (time.sleep(s), f()) for f in [sort, group] * 12]
    for f in late: f.__name__ = "late"
    peaks["one after another"] = together(late)
    # the indexes have all they may: documents are refused, large queries go on
    c.close(); assert s.stop(30) == 0; s, c = start("--memoryLimit", "200"); c.t.keys.create_index("w"); n = 0
    try:
        while n < 1 << 20: c.t.keys.insert_many([{"_id": n + i, "w": f"{n + i:09}" + PAD[:900]} for i in range(5000)]); n += 5000
        assert 0, "the indexes grew beyond their limit"
    except BulkWriteError as e: assert {x["code"] for x in e.details["writeErrors"]} == {146}, e.details["writeErrors"][:2]
    assert own() > 180, own()
    peaks["indexes at their limit"] = together([sort, group, find] * 6); assert peaks["indexes at their limit"] < MB, peaks
    assert not s.panicked()
    print(f"shares: OK, at most this many MB of {MB}: {peaks}, seed {seed}")
except BaseException: print("seed", seed); print(s.log()[-800:]); raise
