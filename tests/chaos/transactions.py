"""Transactions over several shards, while pieces move and servers die."""
import threading, time
from bson import Timestamp
from pymongo.errors import PyMongoError
from tests import move, other, test


@test("Change streams")
def updates_get_their_documents_together(cx):
    """A stream with updateLookup over several shards asks for the documents of many updates at once. Each event must get the document of its own key as it is now, whatever happens to the batch."""
    rs, bad = cx.sharded(), []
    c = rs.client()
    now = lambda: Timestamp((t := c.admin.command("ping")["operationTime"]).time, t.inc + 1)
    en = {"locale": "en", "strength": 1}
    c.app.create_collection("alike", collation=en)
    c.app.create_collection("alone", collation=en)
    c.app.alike.create_index("k", collation={"locale": "simple"})
    for n, k, o in ("app.s", 0, {}), ("app.t", 0, {}), ("app.gone", 0, {}), ("app.alike", "a", {"collation": {"locale": "simple"}}):
        rs.admin({"shardCollection": n, "key": {"k": 1}, **o})
        rs.admin({"split": n, "middle": {"k": k}})
        at = c.config.chunks.find_one({"uuid": c.config.collections.find_one({"_id": n})["uuid"]})["shard"]
        rs.admin({"moveChunk": n, "find": {"k": k}, "to": other(at)})
    c.app.s.insert_many([{"_id": i, "k": i, "p": "x" * (300_000 if abs(i) > 250 else 10)} for i in range(-325, 325)])
    c.app.t.insert_many([{"_id": i % 50, "k": i, "own": i} for i in range(-50, 50)] + [{"_id": "big", "k": 7, "p": "x" * 3_000_000}])
    c.app.gone.insert_many([{"_id": i, "k": i} for i in range(-20, 20)])
    c.app.alike.insert_many([{"_id": x, "k": x} for x in "xXaAbB"])
    c.app.alone.insert_many([{"_id": x} for x in "xyz"])

    def read(at, most=None, **o):
        got, end = [], time.time() + 60
        with at.watch(full_document="updateLookup", max_await_time_ms=100, **o) as w:
            while time.time() < end and len(got) < (most or 10**9) and not (got and got[-1]["ns"]["coll"] == "end"):
                got += [e for e in [w.try_next()] if e]
        return got
    since, on = now(), [s.primary().client().app for s in rs.sets[:2]]
    c.app.s.update_many({"k": {"$gte": -250, "$lt": 250}}, {"$set": {"v": 1}})
    c.app.end.insert_one({})
    [d.command("profile", 2) for d in on]
    got = read(c.app, start_at_operation_time=since)
    [d.command("profile", 0) for d in on]
    finds = sum(d.system.profile.count_documents({"op": {"$in": ["query", "command"]}, "ns": "app.s"}) for d in on)
    cx.note.append(f"{finds} questions for {len(got) - 1} events")
    if len(got) != 501 or not cx.real and finds > 30:
        bad.append(cx.note[-1])

    since = now()
    small = {"k": {"$gte": -250, "$lte": 250}}
    [c.app.s.update_many(q, {"$set": {"v": 2}}) for q in (small, {"$nor": [small]})]  # then come more of 300 kB than one answer holds
    [c.app.t.update_one({"k": 7, "_id": "big"}, {"$inc": {"v": 1}}) for _ in range(40)]
    for i in range(-50, 50):
        for at in (c.app.s, c.app.t) if i % 3 else (c.app.t, c.app.s):
            at.update_one({"k": i, "_id": i if at.name == "s" else i % 50}, {"$inc": {"v": 1}})
    c.app.alike.update_many({}, {"$set": {"v": 1}})
    c.app.alone.update_many({}, {"$set": {"v": 1}})
    c.app.alone.delete_many({"_id": {"$in": ["x", "y"]}})
    c.app.alone.insert_one({"_id": "X"})
    c.app.gone.update_many({}, {"$set": {"v": 1}})
    c.app.gone.drop()
    c.app.t.delete_many({"k": {"$gt": 40}})
    c.app.t.update_many({}, {"$set": {"last": 1}})
    c.app.end.insert_one({})
    want = {(n, d.get("k"), d["_id"]): d for n in ("s", "t", "alike", "alone") for d in c.app[n].find()}
    want["alone", None, "x"] = {"_id": "X"}  # to this collection it is the same

    def judge(what, got):
        ups = [e for e in got if e["operationType"] == "update"]
        wrong = [e for e in ups if e["fullDocument"] != want.get((e["ns"]["coll"], e["documentKey"].get("k"), e["documentKey"]["_id"]))]
        if wrong or got[-1]["ns"]["coll"] != "end":
            bad.append(f"{what}: {len(wrong)} of {len(ups)} updates have another document, {[(e['ns'], e['documentKey'], str(e['fullDocument'])[:80]) for e in wrong[:3]]}, the last event {str(got[-1])[:200]}")
    story = read(c.app, start_at_operation_time=since)
    judge("all", story)
    cx.note.append(f"{len(story)} events")
    if len(story) != 650 + 40 + 200 + 6 + 3 + 3 + 40 + 2 + 9 + 91 + 1:
        bad.append(cx.note[-1])
    for at in [cx.R.randrange(len(story) - 1) for _ in range(5)]:
        rest = read(c.app, resume_after=story[at]["_id"])
        if [e["_id"] for e in rest] != [e["_id"] for e in story[at + 1:]]:
            bad.append(f"resumed after event {at}: {len(rest)} events")
        judge(f"resumed after event {at}", rest)
    stop = threading.Event()

    def moves():
        while not stop.is_set():
            for to in "shard0", "shard1":
                try:
                    rs.admin({"moveChunk": "app.s", "find": {"k": 1}, "to": to})
                except PyMongoError:
                    pass  # it is there, or being cleaned
    t = threading.Thread(target=moves)
    t.start()
    for _ in range(3):
        judge("while pieces move", again := read(c.app, start_at_operation_time=since))
        if [e["_id"] for e in again] != [e["_id"] for e in story]:
            bad.append(f"while pieces move: {len(again)} events")
    stop.set()
    t.join()
    return bad


@test("Sharding")
def transactions_over_shards(cx):
    return cx.storm(cx.sharded(), watch=3, ledger_audit=True)


@test("Sharding")
def pieces_move_among_transactions(cx):
    bad = cx.storm(cx.sharded(), lambda rs: move(cx, rs), watch=3, every=(0.1, 0.5))
    cx.note.append(f"{getattr(cx, 'moved', 0)} pieces moved")
    return bad + ([] if getattr(cx, "moved", 0) else ["no piece was moved"])


@test("Sharding")
def shards_and_routers_die(cx):
    """Any shard, the config server or a router is killed or loses power, also in the middle of a commit over both shards."""
    def trouble(rs):
        s = cx.R.choice(rs.sets[0].servers + rs.sets[1].servers + rs.servers)
        if s.disk and cx.R.random() < 0.7:
            s.power_cut(cx.R)
        else:
            s.kill()
        bad, t = [], None
        if cx.R.random() < 0.4:
            def go():
                try:
                    move(cx, rs)
                except Exception as e:
                    bad.append(e)
            t = threading.Thread(target=go)  # it waits for whoever is down
            t.start()
            time.sleep(cx.R.random() * 0.5)
        s.start()
        if t:
            t.join()
        if bad:
            raise bad[0]
    return cx.storm(cx.sharded(disk_mb=1500), trouble, watch=3, every=(0.5, 2), processes=2)
