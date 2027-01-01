"""Change streams of a cluster: what a shard said that was removed is not left out without a word, one whose collection went ends though its $match drops the event for that, one goes on from a part of a split event, and movePrimary drops nothing."""
import re
from lab import *


def drain(cs, n=1.5):
    got, end = [], time.time() + n
    while time.time() < end and cs.alive:
        if e := cs.try_next():
            got.append(e)
            end = time.time() + n
    return got


ids = lambda es: [e["documentKey"]["_id"] for e in es if "documentKey" in e]
opened = lambda on, *a, **k: (lambda cs: (cs.try_next(), cs)[1])(on.watch(*a, max_await_time_ms=200, **k))
bad = []
with Cluster(3) as k:
    r, a = k.r, k.r.admin
    a.command("enableSharding", "d", primaryShard="s0")

    def sharded():
        a.command("shardCollection", "d.c", key={"k": 1})
        a.command("split", "d.c", middle={"k": 100})
        a.command("moveChunk", "d.c", find={"k": 150}, to="s1")

    sharded()
    only = [{"$match": {"operationType": "insert"}}]
    c, d = opened(r.d.c, only), opened(r.d, only)
    r.d.c.insert_one({"_id": 1, "k": 1})
    drain(c), drain(d)
    r.d.c.drop()
    drain(c)
    if c.alive:
        bad.append("a stream is open for ever though its collection was dropped")
    sharded()
    r.d.c.insert_one({"_id": 2, "k": 150})
    if ids(drain(d)) != [2]:
        bad.append("the stream of the database says no more")
    # a large event in parts
    r.d.command("collMod", "c", changeStreamPreAndPostImages={"enabled": True})
    split, ways = [{"$changeStreamSplitLargeEvent": {}}], ("required", "updateLookup")
    try:
        r.d.c.insert_one({"_id": "big", "k": 1, "p": "x" * (9 << 20)})
    except pymongo.errors.WriteError as e:
        if "File too large" not in str(e):
            raise
        ways = ()   # this build's log segments are too small for it
    for full in ways:
        more = {"full_document": full, "full_document_before_change": "required"}
        s = opened(r.d.c, split, **more)
        r.d.c.update_one({"_id": "big", "k": 1}, {"$inc": {"q": 1}})
        got = drain(s, 3)
        for i, e in enumerate(got):
            left = attempt(lambda: len(drain(opened(r.d.c, split, resume_after=e["_id"], **more))))
            # (the first event is taken by opened)
            if isinstance(left, str):
                bad.append(f"from part {i + 1} of {len(got)} ({full}): {left}"[:200])
    # another primary shard
    r.d.u.insert_one({"_id": 1})
    u = opened(r.d.u)
    a.command("movePrimary", "d", to="s1")
    r.d.u.insert_one({"_id": 2})
    got = [(e["operationType"], *ids([e])) for e in drain(u, 3)]
    if got != [("insert", 2)] or not u.alive:
        bad.append(f"movePrimary is told of as {got}")
    # a shard goes, with what it said
    a.command("moveChunk", "d.c", find={"k": 150}, to="s2")
    w = opened(r.d.c)
    start = w.resume_token
    r.d.c.insert_many([{"_id": i, "k": 150 + i} for i in range(10, 20)])
    a.command("moveChunk", "d.c", find={"k": 150}, to="s0")
    if not until(lambda: a.command("removeShard", "s2").get("state") == "completed", 60):
        setup("the shard does not go")
    def back():
        cs = r.d.c.watch(resume_after=start, max_await_time_ms=200)
        return sorted(i for i in ids(drain(cs, 3)) if isinstance(i, int))
    got = attempt(back)
    if not isinstance(got, str) and got != list(range(10, 20)):
        bad.append(f"what the removed shard said is missing without a word: {got}")
verdict(bool(bad), "; ".join(bad) or "all told of")
