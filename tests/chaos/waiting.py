"""Change streams while the servers get into trouble, and commands that wait: for events, for each other and for transactions."""
import itertools, os, threading, time
import pymongo
from datetime import datetime
from pymongo.errors import OperationFailure, PyMongoError
from pymongo.write_concern import WriteConcern
import streams
from tests import admin, test


# ---- streams
@test("Change streams")
def streams_interrupted_all_the_time(cx):
    return cx.storm(cx.set(1), watch=8)


@test("Change streams")
def streams_on_every_member(cx):
    """Streams move between primary and secondaries, with tokens from one used at another, while the primary changes."""
    def down(rs):
        try:
            admin(rs.primary(), "replSetStepDown", 1, force=True)
        except PyMongoError:
            pass
    return cx.storm(cx.set(3), down, watch=9, every=(2, 4), processes=2)


@test("Change streams")
def streams_with_every_kind_of_change(cx):
    """Updates of every shape on nested documents: replaying what updateDescription says must rebuild each document."""
    rs, R = cx.set(1), cx.R
    w = streams.Watch(rs, R, 3, breaks=0.05, scopes=(None, "app", "app.d")).start()
    c = rs.client(w="majority")
    d = c.app.d
    val = lambda: R.choice([1, 2.5, "s", None, True, [1, 2], {"x": 1, "y": [1, {"z": 2}]}, datetime(2026, 1, 1), [], {}])
    end, n = time.time() + cx.seconds / 2, 0
    while time.time() < end:
        i, f = R.randrange(20), R.choice(["a", "b", "a.b", "b.x", "a.0", "l", "l.1", "l.3.k", "x.y.z", "12"])
        u = R.choice([{"$set": {f: val()}}, {"$unset": {f: 1}}, {"$push": {f: {"$each": [val(), val()], "$slice": R.choice([-3, 3, 5])}}}, {"$inc": {f: 1}}, {"$pop": {f: R.choice([1, -1])}}, {"$pull": {f: 1}}, {"$rename": {f: "r" + f}},
                      [{"$set": {f: "$a", "n": {"$add": [1, 2]}}}, {"$unset": "b"}], [{"$replaceWith": {"_id": "$_id", "l": "$l", "q": val()}}], [{"$set": {"l": {"$slice": ["$l", 2]}}}]])
        k = R.random()
        try:
            if k < 0.7:
                d.update_one({"_id": i}, u, upsert=True)
            elif k < 0.75:
                d.replace_one({"_id": i}, {"a": val(), "l": [val() for _ in range(5)]}, upsert=True)
            elif k < 0.8:
                d.delete_one({"_id": i})
            elif k < 0.85:
                with c.start_session() as s, s.start_transaction():
                    for j in range(R.randrange(1, 5)):
                        d.update_one({"_id": i}, {"$set": {f"t{j}": val()}}, upsert=True, session=s)
                        d.delete_one({"_id": R.randrange(20)}, session=s)
            elif k < 0.855:
                d.rename("e", dropTarget=True)
            elif k < 0.857:
                c.app.e.drop()
            elif k < 0.86:
                c.drop_database("app2")
            else:
                c.app2.x.update_many({}, {"$inc": {"n": 1}})
                c.app2.x.insert_one({"n": R.randrange(9)})
            n += 1
        except OperationFailure as e:
            if e.code not in (2, 28, 14, 56, 40, 16837, 26, 112, 28689, 28724, 17124, 17053, 10065):  # which code an update is refused with is for the harness
                raise
    # drop and rename end a stream on that collection, which is another case
    w.watchers = [x for x in w.watchers if not x.scope or "." not in x.scope or (setattr(x, "stopping", True), False)[1]]
    bad = w.judge()
    cx.note.append(f"{n} changes, {getattr(w, 'summary', '')}")
    return bad


@test("Change streams")
def readers_that_the_log_overtakes(cx):
    """The log and a capped collection run past slow readers. They must be told, never skip in silence; one that keeps up gets everything."""
    rs, bad = cx.set(1, args=["--oplogSize", "16"]), []
    s = rs.primary()
    c = s.client()
    s.raw({"setParameter": 1, "syncdelay": 1})  # MongoDB cuts its log only behind a checkpoint, once a minute
    c.app.create_collection("cap", capped=True, size=1 << 20)
    c.app.cap.insert_many([{"_id": -i, "n": -i} for i in range(10, 0, -1)])
    c.app.c.insert_many([{"_id": -i, "n": -i} for i in range(10, 0, -1)])
    log = c.local.oplog.rs
    mark = log.find_one({"ns": "app.c"}, sort=[("$natural", 1)]) or log.find_one(sort=[("$natural", -1)])
    mark = mark["ts"]

    def begin(db, cmd):
        r = s.raw(cmd, db)
        if not r.get("ok"):
            raise RuntimeError(f"{cmd}: {r}")
        return r["cursor"]

    slow = {
        "change stream": ("app", "c", begin("app", {"aggregate": "c", "pipeline": [{"$changeStream": {"startAtOperationTime": mark}}], "cursor": {"batchSize": 1}})),
        "tailable cursor on the log": ("local", "oplog.rs", begin("local", {"find": "oplog.rs", "filter": {"ts": {"$gte": mark}}, "tailable": True, "awaitData": True, "batchSize": 1})),
        "cursor on the log": ("local", "oplog.rs", begin("local", {"find": "oplog.rs", "filter": {}, "batchSize": 1})),
        "tailable cursor on a capped collection": ("app", "cap", begin("app", {"find": "cap", "tailable": True, "awaitData": True, "batchSize": 1})),
        "cursor on a capped collection": ("app", "cap", begin("app", {"find": "cap", "batchSize": 1})),
    }
    token = slow["change stream"][2]["postBatchResumeToken"]

    got, stop, last = {"stream": [], "capped": []}, threading.Event(), [None]

    def follow(kind):
        k = s.client()
        try:
            if kind == "stream":
                with k.app.c.watch([{"$match": {"operationType": "insert"}}], start_at_operation_time=mark, max_await_time_ms=100) as w:
                    while last[0] is None or not got[kind] or got[kind][-1] < last[0]:
                        e = w.try_next()
                        if e:
                            got[kind].append(e["fullDocument"]["n"])
                        elif stop.is_set():
                            break
            else:
                q = k.app.cap.find({}, cursor_type=pymongo.CursorType.TAILABLE_AWAIT).max_await_time_ms(100)
                while q.alive and (last[0] is None or not got[kind] or got[kind][-1] < last[0]):
                    for x in q:
                        got[kind].append(x["n"])
                    if stop.is_set():
                        break
        except PyMongoError as e:
            got[kind].append(f"{getattr(e, 'code', '')} {str(e)[:200]}")

    readers = [threading.Thread(target=follow, args=(k,), daemon=True) for k in got]
    for t in readers:
        t.start()
    n, end = 0, time.time() + 60
    while time.time() < end and (log.find_one(sort=[("$natural", 1)])["ts"] <= mark or n < 400):
        for _ in range(10):
            c.app.c.insert_one({"n": n, "p": "z" * 100_000})
            c.app.cap.insert_one({"n": n, "p": "z" * 1000})
            n += 1
        c.app.c.delete_many({"n": {"$lt": n - 50}})
    for _ in range(3000):  # small ones, to run past everything in the capped collection
        c.app.cap.insert_one({"n": n, "p": "z" * 1000})
        n += 1
    c.app.c.insert_one({"n": n})
    c.app.cap.insert_one({"n": n})
    last[0] = n
    if log.find_one(sort=[("$natural", 1)])["ts"] <= mark:
        return ["the log grows past its size and never forgets"]
    for t in readers:
        t.join(15)
    stop.set()
    for kind, have in got.items():
        wrong = [x for x in have if not isinstance(x, int)]
        have = [x for x in have if isinstance(x, int)]
        if kind == "stream" and (wrong or have[-1:] != [n] or any(b <= a for a, b in zip(have, have[1:])) or set(range(400)) - set(have)):
            bad.append(f"the stream that kept up: {len(have)} events, last {have[-1:]}, of {n}: {wrong}, {sorted(set(range(400)) - set(have))[:5]} missing")
        if kind == "capped" and (odd := [w for w in wrong if not w.startswith("136 ")]):   # CappedPositionLost is the one way to be told
            bad.append(f"the tailable cursor ended with another error: {odd[:2]}")
        if kind == "capped" and not wrong and have != sorted({*range(-10, n + 1)}):
            bad.append(f"the tailable cursor skipped without a word: {sorted({*range(-10, n + 1)} - set(have))[:8]} missing, {len(have)} read")

    said = {}
    for name, (db, coll, cur) in slow.items():
        r, seen = s.raw({"getMore": cur["id"], "collection": coll, "batchSize": 1000}, db), "-"
        if r.get("ok"):
            seen = [str(x.get("n", x.get("ts", (x.get("fullDocument") or {}).get("n"))))[:40] for x in r["cursor"]["nextBatch"][:3]]
        said[name] = (r.get("code"), r.get("codeName"), sorted(r.get("errorLabels", [])), seen)
    for how in {"resumeAfter": token}, {"startAfter": token}, {"startAtOperationTime": mark}:
        r, seen = s.raw({"aggregate": "c", "pipeline": [{"$changeStream": how}], "cursor": {}}, "app"), "-"
        for _ in range(5):  # it may only find out when it reads
            if r.get("ok"):
                seen = [(x["operationType"], str(x["documentKey"]["_id"])[-6:]) for x in r["cursor"].get("firstBatch", r["cursor"].get("nextBatch"))[:3]]
                if seen:
                    break
                r = s.raw({"getMore": r["cursor"]["id"], "collection": "c", "maxTimeMS": 500}, "app")
        said[f"a stream opened with {next(iter(how))}"] = (r.get("code"), r.get("codeName"), sorted(r.get("errorLabels", [])), seen)
    for name, (code, *_, labels, seen) in said.items():
        want = 286 if "opened" in name else 136
        if code != want or labels != (["NonResumableChangeStreamError"] if want == 286 else []):
            bad.append(f"{name}: " + (f"no error, goes on with {seen}" if code is None else f"error {code} {labels}") + f", where MongoDB says {want}")
    return bad


@test("Change streams")
def a_short_wait_does_not_end_work(cx):
    """maxAwaitTimeMS says how long to wait when there is nothing. While there is something to do, a cursor that waits takes the time it needs, at a router too."""
    from shards import two_shards
    rs, one, bad = cx.sharded(args=["--setParameter", "enableTestCommands=1"]), cx.set(1), []
    c = rs.client()
    two_shards(rs, c, "app.s")
    c.app.s.insert_many([{"_id": i, "k": i} for i in range(-20, 30)])
    slow = {"configureFailPoint": "failCommand", "mode": "alwaysOn", "data": {"failCommands": ["find", "aggregate"], "blockConnection": True, "blockTimeMS": 10}}
    with c.app.s.watch(full_document="updateLookup", max_await_time_ms=50) as w:
        w.try_next()
        [admin(s.primary(), slow) for s in rs.sets[:2]]
        c.app.s.update_many({}, {"$set": {"v": 1}})
        got, end = [], time.time() + 20
        try:
            while len(got) < 50 and time.time() < end:
                got += [e["fullDocument"] for e in [w.try_next()] if e]
        except PyMongoError as e:
            bad.append(f"the stream: {e}"[:200])
        [admin(s.primary(), {**slow, "mode": "off"}) for s in rs.sets[:2]]
    if not bad and sorted(d["_id"] for d in got if d["v"] == 1) != list(range(-20, 30)):
        bad.append(f"the stream: {len(got)} events, {got[:3]}")
    no = {"$expr": {"$eq": [{"$sum": {"$map": {"input": {"$range": [0, 200]}, "in": "$$this"}}}, "$i"]}}
    for where, d in ("router", rs.routers[0].client().app), ("member", one.client().app):
        d.create_collection("cap", capped=True, size=1 << 24)
        d.cap.insert_many([{"i": -i} for i in range(20000)])
        cur = d.command({"find": "cap", "filter": {"$or": [{"i": 0}, {"last": 1}, no]}, "tailable": True, "awaitData": True, "batchSize": 1})["cursor"]
        try:
            more = lambda: d.command({"getMore": cur["id"], "collection": "cap", "maxTimeMS": 1})["cursor"]["nextBatch"]
            seen = more()
            d.cap.insert_one({"last": 1})
            end = time.time() + 5
            while not seen and time.time() < end:
                seen += more()
            if [x.get("last") for x in seen] != [1]:
                bad.append(f"the tailable cursor at a {where}: {seen[:3]}")
        except PyMongoError as e:
            bad.append(f"the tailable cursor at a {where}: {e}"[:200])
    return bad


@test("Change streams")
def the_last_event_of_two_shards(cx):
    """Both shards of an idle cluster have their last event at the same cluster time. A stream over them must give both at once, and not ask the shards without end."""
    from shards import two_shards
    theirs = cx.real
    rs, bad = cx.sharded(args=["--setParameter", "periodicNoopIntervalSecs=1"] if theirs else []), []
    c = rs.client()
    two_shards(rs, c, "app.s")
    c.app.s.insert_many([{"_id": i, "k": i} for i in range(-50, 50)])
    on = [s.primary().client() for s in rs.sets]
    asked = lambda: sum(x.admin.command("serverStatus")["opcounters"]["command"] for x in on)
    written = lambda: sum(x.local["oplog.rs"].count_documents({"op": "n"}) for x in on)
    a, w, slowest = asked(), written(), 0
    for n in range(10):
        with c.app.s.watch(max_await_time_ms=200) as s:
            s.try_next()
            time.sleep(1.02 - time.time() % 1)  # the times of a new second begin with 1 on both
            c.app.s.update_many({}, {"$inc": {"v": 1}})
            got, t0 = 0, time.time()
            while got < 100 and time.time() - t0 < 3:
                got += s.try_next() is not None
            took = time.time() - t0
        slowest = max(slowest, took)
        if got < 100 or took > 1 and not theirs:
            bad.append(f"update {n}: {got} of 100 events after {took:.1f} s")
    a, w = asked() - a, written() - w
    cx.note.append(f"{a} commands and {w} empty writes at the shards, {slowest * 1000:.0f} ms at most")
    return bad + ([cx.note[-1]] if (a > 400 or w > 100) and not theirs else [])


@test("Change streams")
def who_waits_does_no_work(cx):
    """Streams and tailable cursors wait at every member of a set and at a router, also for a shard that has lost its majority. None of the servers may be busy meanwhile."""
    from shards import two_shards

    def used(p):
        with open(f"/proc/{p.process.pid}/stat") as f:
            return sum(map(int, f.read().rsplit(")", 1)[1].split()[11:13])) / os.sysconf("SC_CLK_TCK")

    def busy(what, servers, waits):
        ts = [threading.Thread(target=w) for w in waits]
        [t.start() for t in ts]
        time.sleep(0.5)
        a = [used(p) for p in servers]
        time.sleep(2)
        a = [(used(p) - x) / 2 for p, x in zip(servers, a)]
        [t.join() for t in ts]
        cx.note.append(f"{what}: {max(a):.2f} processors")
        if max(a) > 0.25:
            bad.append(f"{what}: {[round(x, 2) for x in a]} processors")
    one, rs, bad = cx.set(3), cx.sharded(members=3), []
    c, m = rs.client(w="majority"), one.client(w=3)
    m.app.create_collection("cap", capped=True, size=1 << 20)
    m.app.cap.insert_one({})
    two_shards(rs, c, "app.cap")
    c.app.cap.insert_many([{"_id": k, "k": k} for k in (-1, 1)])

    def stream(at):
        s = at.app.cap.watch(max_await_time_ms=3000)
        s.try_next()
        return s.try_next
    ends = [p.client() for p in one.servers]
    tail = lambda at, name="cap": lambda: list(at.app[name].find({}, cursor_type=pymongo.CursorType.TAILABLE_AWAIT).max_await_time_ms(3000))
    busy("streams", one.servers, [stream(x) for x in ends])
    busy("tailable cursors", one.servers, [tail(x) for x in ends])
    for how in "primary", "secondary":
        busy(f"a router with {how} reads", rs.servers, [stream(rs.routers[0].client(readPreference=how))])
    c.app.create_collection("log", capped=True, size=1 << 20)
    c.app.log.insert_one({})
    t0 = time.time()
    busy("a router's tailable cursor", rs.servers, [tail(rs.routers[0].client(), "log")])
    if time.time() - t0 > 5:
        bad.append(f"a tailable cursor at a router waited {time.time() - t0:.1f} s instead of 3")
    # what happens on one shard has to wait for the other, which can't confirm anything
    on = int(c.config.chunks.find_one({"min": {"k": 0}})["shard"][-1])
    s, off = stream(rs.routers[0].client()), rs.sets[1 - on].secondaries()
    [p.pause() for p in off]
    c.app.cap.with_options(write_concern=WriteConcern(1)).update_one({"_id": 1, "k": 1}, {"$set": {"v": 1}})
    busy("a shard without a majority", [p for p in rs.servers if p not in off], [s])
    [p.resume() for p in off]
    end = time.time() + 20
    while not (e := s()) and time.time() < end:
        pass
    return bad + ([] if e else ["the event that had to wait never came"])


# ---- waiting for transactions
@test("Transactions")
def writes_wait_for_transactions(cx):
    """Writes that have changed something already come upon what a transaction holds. The command that ends the transaction must get
    through at once, on whatever connection, and also when hundreds wait."""
    rs = cx.set(1)
    each = 20
    cs = [rs.client(maxPoolSize=1) for _ in range(2 * each)]
    cs[0].app.w.insert_many([{"_id": i, "v": 0} for i in range(each * 10)])
    for c in cs:
        c.admin.command("ping")
    bad, end = [], time.time() + cx.seconds
    kinds = itertools.cycle(["insert", "many", "several", "crowd"])
    want = 0
    while time.time() < end and not bad:
        kind, open_ = next(kinds), []
        for i in range(each):
            s = cs[i].start_session()
            s.start_transaction()
            cs[i].app.w.insert_one({"_id": f"{kind}{i}"}, session=s)
            cs[i].app.w.update_one({"_id": i * 10 + 5}, {"$inc": {"v": 1}}, session=s)
            open_.append(s)
            want += 1

        def go(i):
            c = cs[each + i % each] if kind != "crowd" else rs.client(maxPoolSize=1)
            try:
                if kind == "insert":
                    c.app.w.insert_many([{"_id": f"before{i}"}, {"_id": f"{kind}{i}"}])
                elif kind == "many":
                    c.app.w.update_many({"_id": {"$gte": i * 10, "$lt": i * 10 + 10}}, {"$inc": {"v": 1}})
                elif kind == "several":
                    c.app.command({"update": "w", "updates": [{"q": {"_id": i * 10 + k}, "u": {"$inc": {"v": 1}}} for k in (4, 5)]})
                else:
                    c.app.w.update_one({"_id": 5}, {"$inc": {"v": 1}})
                    c.close()
            except pymongo.errors.BulkWriteError as e:
                if kind != "insert" or e.details["writeErrors"][0]["code"] != 11000:
                    bad.append(f"{kind}: {e}")
        n = 200 if kind == "crowd" else each
        want += {"insert": 0, "many": each * 10, "several": each * 2, "crowd": n}[kind]
        ts = [threading.Thread(target=go, args=(i,)) for i in range(n)]
        [t.start() for t in ts]
        time.sleep(0.4)
        t0 = time.time()
        # reads all, so that it needs a thread of its own
        list(cs[0].app.w.aggregate([{"$lookup": {"from": "w", "localField": "no", "foreignField": "none", "as": "a"}}, {"$count": "n"}], session=open_[0]))
        [s.commit_transaction() for s in open_]
        [t.join() for t in ts]
        if time.time() - t0 > 10:
            bad.append(f"{kind}: {time.time() - t0:.0f} s until all could go on")
        cs[0].app.w.delete_many({"_id": {"$type": "string"}})
    got = sum(d["v"] for d in cs[0].app.w.find())
    return bad + ([f"counted {got}, not {want}"] if got != want and not bad else [])
