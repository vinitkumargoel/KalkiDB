"""playlog.py [seed] [steps]: the playback log, a capped collection that players write to and several readers tail. One random history of
writes, overwritten places, readers that fall behind, changes of size, renames and drops; after each step both servers must agree.
Without --all it leaves out what is known to differ (see README.md), so that anything new stands out."""
import datetime as dt, random, re, sys
from bson import Int64
from bson.son import SON
from pair import CODEC, CLOCK, Pair

ALL = "--all" in sys.argv and not sys.argv.remove("--all")
seed, steps = int(sys.argv[1]) if len(sys.argv) > 1 else 1, int(sys.argv[2]) if len(sys.argv) > 2 else 1500
r = random.Random(seed)
p = Pair("vs_playlog", out=f"/tmp/vs_playlog_{seed}.jsonl")
n, readers, name = 0, [], "log"
own = [s.c.start_session() for s in (p.m, p.k)]  # a cursor belongs to its session


def create():
    global name
    o = SON([("create", name), ("capped", True), ("size", r.choice([4096, 5000, 20000, 100_000]))])
    if r.random() < .6: o["max"] = r.choice([1, 3, 20, 100])
    p.do("create", o)
    if r.random() < .5: p.do("index", {"createIndexes": name, "indexes": [{"key": {"s": 1}, "name": "s"}, {"key": {"ev": 1, "t": -1}, "name": "ev"}]})
    if r.random() < .3: p.do("ttl", {"createIndexes": name, "indexes": [{"key": {"at": 1}, "name": "at", "expireAfterSeconds": 10**8}]})


def event():
    global n
    n += 1
    return SON([("_id", n), ("s", r.randint(1, 6)), ("ev", r.choice(["play", "pause", "seek", "stall", "end"])), ("t", r.randint(0, 5000)), ("at", dt.datetime(2026, 12, 1) + dt.timedelta(seconds=n)), ("pad", "x" * r.choice([0, 10, 200, 1500 if r.random() < .3 else 50]))])


def write():
    ds = [event() for _ in range(r.choice([1, 1, 2, 5, 40]))]
    if r.random() < .05: ds.insert(r.randint(0, len(ds)), dict(ds[0]))
    if r.random() < .02: ds.append({"_id": -n, "pad": "y" * r.choice([4000, 6000, 30000])})
    p.do("write", {"insert": name, "documents": ds, "ordered": r.random() < .7})


def look():
    x = r.random()
    if x < .3: p.do("all", {"find": name, "batchSize": r.choice([1, 101])})
    elif x < .5: p.do("newest first", {"find": name, "sort": {"$natural": -1}, "limit": r.choice([0, 1, 5]), "filter": r.choice([{}, {"s": r.randint(1, 6)}])})
    elif x < .6: p.do("by index", {"find": name, "filter": {"s": r.randint(1, 6)}, "sort": SON([("t", 1), ("_id", 1)])})
    elif x < .7: p.do("last of each session", {"aggregate": name, "pipeline": [{"$group": {"_id": "$s", "last": {"$last": "$ev"}, "n": {"$sum": 1}}}, {"$sort": {"_id": 1}}], "cursor": {}})
    elif x < .8: p.do("natural in a pipeline", {"aggregate": name, "pipeline": [{"$sort": {"$natural": -1}}, {"$limit": 3}], "cursor": {}})
    elif x < .9: p.do("distinct", {"distinct": name, "key": "ev"}, sort=True)
    else: p.do("size", {"aggregate": name, "pipeline": [{"$collStats": {"storageStats": {}, "count": {}}}, {"$project": {"count": 1, "storageStats.count": 1, "size": "$storageStats.size", "max": "$storageStats.max", "maxSize": "$storageStats.maxSize", "avg": "$storageStats.avgObjSize"}}], "cursor": {}})


def open_reader():
    cmd = SON([("find", name), ("filter", r.choice([{}, {}, {"s": r.randint(1, 6)}, {"_id": {"$gt": n - 5}}, {"ev": {"$in": ["stall", "end"]}}])), ("tailable", True)])
    if r.random() < .6: cmd["awaitData"] = True
    if r.random() < .6: cmd["batchSize"] = r.choice([0, 1, 3])
    if r.random() < .2: cmd["projection"] = {"ev": 1, "s": 1}
    if r.random() < .2: cmd["hint"] = {"$natural": r.choice([1, 1, -1]) if ALL else 1}
    if r.random() < .1 and (ALL or "hint" not in cmd): cmd["sort"] = {"$natural": r.choice([1, -1])}
    if r.random() < .1: cmd["skip"] = 2
    out = [s.db.command(SON(cmd), session=o, codec_options=CODEC, check=False) for s, o in zip((p.m, p.k), own)]
    ids = [(x.get("cursor") or {}).get("id") for x in out]
    p.compare("open reader", cmd, *[tidy(x) for x in out])
    if all(ids): readers.append((ids, name, cmd))


def tidy(x):
    c = x.get("cursor")
    if c and "firstBatch" in c and not c["firstBatch"] and not ALL: c = {**c, "id": 0}  # an empty log and batchSize 0
    out = SON((k, v) for k, v in x.items() if k not in CLOCK and k != "cursor")
    if c: out["batch"] = SON([("open", bool(c["id"])), ("ns", c["ns"]), ("rows", c.get("firstBatch", c.get("nextBatch")))])
    return out


def read_on():
    if not readers: return open_reader()
    i = r.randrange(len(readers)); ids, on, cmd = readers[i]
    more = SON([("collection", on)])
    if r.random() < .5: more["batchSize"] = r.choice([1, 2, 10])
    if cmd.get("awaitData"): more["maxTimeMS"] = 1
    out = [s.db.command(SON([("getMore", Int64(c))] + list(more.items())), session=o, codec_options=CODEC, check=False) for s, c, o in zip((p.m, p.k), ids, own)]
    p.compare("read on", SON([("opened", cmd), ("more", more)]), *[tidy_err(tidy(x), c) for x, c in zip(out, ids)])
    if not all((x.get("cursor") or {}).get("id") for x in out): readers.pop(i)


def tidy_err(x, cid):
    if "errmsg" in x: x["errmsg"] = x["errmsg"].replace(str(cid), "ID")
    if x.get("code") == 136 and not ALL: x["errmsg"] = "the place is gone"
    return x


def change():
    global name
    x = r.random()
    if not ALL and (.5 <= x < .7 or .91 <= x < .97): x = .1
    if x < .3: p.do("update", {"update": name, "updates": [{"q": {"_id": r.randint(max(1, n - 60), n + 1)}, "u": r.choice([{"$set": {"ev": "seen"}}, {"$inc": {"t": 1}}, {"$set": {"pad": "z" * r.choice([5, 300, 3000])}}, {"$unset": {"pad": 1}}])}]})
    elif x < .45: p.do("delete", {"delete": name, "deletes": [{"q": {"_id": r.randint(max(1, n - 60), n + 1)}, "limit": 1}]})
    elif x < .5: p.do("delete session", {"delete": name, "deletes": [{"q": {"s": 3}, "limit": 0}]})
    elif x < .6: p.do("other size", SON([("collMod", name), ("cappedSize", r.choice([4096, 9000, 50000, 1, 0, 2**50 * 2]))]))
    elif x < .7: p.do("other max", SON([("collMod", name), ("cappedMax", r.choice([2, 10, 50, 0, -1, 2**31]))]))
    elif x < .75: p.do("upsert", {"update": name, "updates": [{"q": {"_id": n + 1000}, "u": {"$inc": {"t": 1}}, "upsert": True}]})
    elif x < .8:
        ss = [s.c.start_session() for s in (p.m, p.k)]
        for s in ss: s.start_transaction()
        p.do("write in a transaction", {"insert": name, "documents": [event()]}, sessions=ss)
        for s in ss:
            try: s.commit_transaction() if n % 2 else s.abort_transaction()
            except Exception: pass
    elif x < .85:
        to = "log" if name != "log" else "log2"
        p.do("rename", {"renameCollection": f"{p.name}.{name}", "to": f"{p.name}.{to}", "dropTarget": True}, db="admin"); name = to
    elif x < .88: p.do("truncate", {"delete": name, "deletes": [{"q": {}, "limit": 0}]})
    elif x < .91:
        p.do("drop", {"drop": name}); create()
    elif x < .94:
        p.do("copy as capped", SON([("cloneCollectionAsCapped", name), ("toCollection", "copy"), ("size", r.choice([4096, 10000]))])); p.do("the copy", {"find": "copy"}); p.do("drop copy", {"drop": "copy"})
    elif x < .97: p.do("make capped", SON([("convertToCapped", name), ("size", r.choice([4096, 30000]))]))
    else: p.do("list", {"aggregate": name, "pipeline": [{"$listCatalog": {}}, {"$project": {"md.options.capped": 1, "md.options.size": 1, "md.options.max": 1}}], "cursor": {}})


create()
for _ in range(steps):
    r.choices([write, look, open_reader, read_on, change], [10, 6, 2, 12, 4])[0]()
p.do("all at the end", {"find": name}); p.do("indexes", {"listIndexes": name})
p.report()
