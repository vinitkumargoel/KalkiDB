"""Copies that fall behind and catch up, new members, and writes and commits that are sent twice."""
import os, time, uuid
from bson import Binary, Int64
from pymongo.errors import OperationFailure, PyMongoError
import load
from cluster import Lost
from tests import admin, test


# ---- copies that fall behind
@test("Replication")
def lagging_copy_catches_up(cx):
    rs = cx.set(3)
    lame = cx.R.choice(rs.secondaries())

    def lag(rs):
        lame.pause()
        time.sleep(cx.R.uniform(1, 4))
        lame.resume()
    return cx.storm(rs, lag, every=(0.2, 1), watch=4)


@test("Replication")
def new_member_copies_under_load(cx):
    """Members join while everything changes, one is killed in the middle of copying; the copy must be exact."""
    rs = cx.set(1)
    c = rs.client(w=1)
    c.bulk.ballast.insert_many([{"_id": i, "p": "y" * 1000, "a": i % 97} for i in range(60000)])
    c.bulk.ballast.create_index("a")
    from cluster import Server

    def reconfig(change):
        for _ in range(60):
            cfg = admin(rs.primary(), "replSetGetConfig")["config"]
            change(cfg)
            cfg["version"] += 1
            try:
                admin(rs.primary(), "replSetReconfig", cfg)
                return
            except PyMongoError as e:
                err = e
                time.sleep(0.5)
        raise err

    def trouble(rs):
        if len(rs.servers) >= 3:
            for _ in range(3):
                c.bulk.ballast.update_many({"a": cx.R.randrange(97)}, {"$inc": {"n": 1}})
            return
        s = Server(rs.binary, rs.args, name=f"late{len(rs.servers)}-{cx.seed}").start()
        n = len(rs.servers)
        rs.servers.append(s)
        reconfig(lambda cfg: cfg["members"].append({"_id": n, "host": s.address, "priority": 0, "votes": 0}))
        time.sleep(cx.R.uniform(0.1, 0.6))
        s.kill()
        c.bulk.ballast.delete_many({"a": n})
        c.bulk.ballast.insert_many([{"_id": f"{n}/{i}", "a": i % 97} for i in range(3000)])
        s.start()
    bad = cx.storm(rs, trouble, watch=3, every=(0.5, 1), pause=0.005)
    if len(rs.servers) != 3:
        bad.append(f"{len(rs.servers)} members, expected 3")
    rs.wait_healthy()
    reconfig(lambda cfg: cfg["members"][1].update(priority=5, votes=1))
    reconfig(lambda cfg: cfg["members"][2].update(priority=1, votes=1))
    end = time.time() + 40
    while rs.primary() is not rs.servers[1] and time.time() < end:
        time.sleep(0.2)
    if rs.primary() is not rs.servers[1]:
        bad.append("the member with the highest priority did not take over within 40 s")
    return bad


@test("Replication")
def copy_too_old_for_the_log(cx):
    """A member returns after its place in the log was overwritten. It must not serve wrong data; emptied, it copies everything.
    The others keep up to 8 GB for it, but only while their disks have room: small ones make it soon."""
    rs, bad = cx.set(3, disk_mb=2500, args=["--oplogSize", "16"]), []
    c = rs.client(w=1)
    c.app.c.insert_one({"_id": 0})
    rs.wait_healthy()
    late = cx.R.choice(rs.secondaries())
    late.stop()
    log = rs.primary().client().local.oplog.rs
    first = log.find_one(sort=[("$natural", 1)])["ts"]
    mark = log.find_one(sort=[("$natural", -1)])["ts"]
    end = time.time() + 100
    i = 0
    while time.time() < end and log.find_one(sort=[("$natural", 1)])["ts"] <= mark:
        c.app.fill.insert_many([{"_id": i + j, "p": "z" * 100_000} for j in range(100)])
        c.app.fill.delete_many({"_id": {"$lt": i}})
        i += 100
        time.sleep(0.1)
    if log.find_one(sort=[("$natural", 1)])["ts"] <= mark:
        return [f"the log is kept for the member although the disk is small: still starts at {first} after {i * 0.1:.0f} MB"]
    # the stream from before is gone too, and says so
    try:
        with c.watch(start_at_operation_time=mark, max_await_time_ms=100) as s:
            s.try_next()
        bad.append("a change stream started at a time the log no longer has")
    except OperationFailure as e:
        if e.code != 286:
            bad.append(f"a stream from before the log starts: error {e.code}, not 286 ChangeStreamHistoryLost")
    late.start()
    time.sleep(4)
    st = admin(rs.primary(), "replSetGetStatus")["members"]
    m = next(x for x in st if x["name"] == late.address)
    if m["state"] == 2:
        rs.wait_healthy()  # copying everything again by itself is fine as well
    else:
        try:
            n = late.client(readPreference="secondaryPreferred").app.fill.count_documents({})
            bad.append(f"a member that is too old, in state {m['stateStr']}, answers reads ({n} documents)")
        except PyMongoError:
            pass
        late.stop()
        import shutil
        shutil.rmtree(late.dir)
        os.mkdir(late.dir)
        late.start()
        rs.wait_healthy()
    return bad + load.same_everywhere(rs)


@test("Replication")
def kinds_of_members(cx):
    """Priority 0, hidden, delayed and arbiter members do what they are for."""
    rs, bad = cx.set(5, members=[{"priority": 2}, {"priority": 1}, {"priority": 0, "hidden": True}, {"priority": 0, "secondaryDelaySecs": 4, "hidden": True}, {"arbiterOnly": True}],
                settings={}), []
    a, b, hidden, delayed, arbiter = rs.servers
    h = admin(rs.primary(), "hello")
    if sorted(h["hosts"]) != sorted([a.address, b.address]) or h.get("arbiters") != [arbiter.address] or h.get("passives"):
        bad.append(f"hello lists hosts {h.get('hosts')}, passives {h.get('passives')}, arbiters {h.get('arbiters')}")
    for s, k in ((hidden, "hidden"), (delayed, "secondaryDelaySecs"), (arbiter, "arbiterOnly")):
        if not admin(s, "hello").get(k):
            bad.append(f"hello of the {k} member doesn't say so")
    c = rs.client(w=2)
    c.app.c.insert_one({"_id": 1, "at": time.time()})
    t0 = time.time()
    see = lambda s: s.client(readPreference="secondaryPreferred").app.c.find_one({"_id": 1})
    while not see(hidden) and time.time() < t0 + 5:
        time.sleep(0.05)
    if not see(hidden):
        bad.append("the hidden member doesn't get writes")
    if see(delayed) and time.time() < t0 + 3:
        bad.append("the delayed member has the write at once")
    while not see(delayed) and time.time() < t0 + 20:
        time.sleep(0.1)
    if not 3 < time.time() - t0 < 12:
        bad.append(f"a delay of 4 s took {time.time() - t0:.1f} s")
    try:
        see(arbiter)
        bad.append("the arbiter answers reads")
    except PyMongoError:
        pass
    a.kill()
    p = rs.primary(among=[b, hidden, delayed, arbiter])
    if p is not b:
        bad.append(f"{p.name} with priority 0 became primary")
    b.kill()
    time.sleep(5)
    for s in (hidden, delayed, arbiter):
        if admin(s, "hello")["isWritablePrimary"]:
            bad.append("a member with priority 0 became primary")
    a.start()
    b.start()
    end = time.time() + 40
    while rs.primary() is not a and time.time() < end:
        time.sleep(0.2)
    if rs.primary() is not a:
        bad.append("the member with the highest priority did not take over again")
    return bad


@test("Replication")
def only_one_leader_a_term(cx):
    """Two members, no majority without the other: a lone member never confirms, and no term ever has two leaders."""
    rs, bad, leaders = cx.set(3), [], {}
    end = time.time() + cx.seconds
    while time.time() < end:
        k = cx.R.sample(rs.servers, 2)
        rs.net.split(k[:1], [s for s in rs.servers if s is not k[0]])
        if cx.R.random() < 0.5:
            rs.net.split(k[1:], [s for s in rs.servers if s is not k[1]])  # now nobody has a majority
        for _ in range(cx.R.randrange(5, 40)):
            for s in rs.servers:
                h = admin(s, "hello")
                if h["isWritablePrimary"]:
                    e = str(h["electionId"])
                    if leaders.setdefault(e, s.name) != s.name:
                        bad.append(f"two leaders in term {e}: {leaders[e]} and {s.name}")
            time.sleep(0.05)
        rs.net.heal()
        time.sleep(cx.R.random())
    # no majority at all: majority writes time out, and the leader gives up
    p = rs.wait_healthy()
    for s in rs.servers:
        if s is not p:
            s.kill()
    r = p.raw({"insert": "c", "documents": [{"_id": 1}], "writeConcern": {"w": "majority", "wtimeout": 1000}}, "app")
    if r["ok"] == 1 and "writeConcernError" not in r:
        bad.append("a lone member confirmed a majority write")
    time.sleep(4)
    if admin(p, "hello")["isWritablePrimary"]:
        bad.append("a leader without a majority still leads after 4 s")
    rs.heal()
    rs.wait_healthy()
    cx.note.append(f"{len(leaders)} terms")
    return bad + (["too few elections"] if len(leaders) < 2 else [])


# ---- writes and commits sent twice
def until_leader(rs, s, cmd, db="admin"):
    """Sends cmd until a primary takes it. Returns its answer."""
    for _ in range(40):
        try:
            r = s.raw(cmd, db)
            if r["ok"] == 1 or r.get("code") not in (10107, 11600, 11602, 13435, 13436, 189, 91):
                return r
        except (Lost, OSError):
            pass
        time.sleep(0.25)
        s = rs.primary()
    raise RuntimeError(f"no primary took {next(iter(cmd))}")


@test("Retryable writes")
def same_write_sent_to_the_next_primary(cx):
    """The answer got lost with the old primary; the client repeats the write at the new one, or after a power cut. It counts once."""
    rs, bad = cx.set(3, disk_mb=1500), []
    c = rs.client(w="majority")
    wc = {"w": "majority", "wtimeout": 15000}
    fam = lambda q, **o: {"findAndModify": "c", "query": {"_id": q} if not isinstance(q, dict) else q, **o}
    inc = {"$inc": {"n": 1}}
    writes = {
        "update of two": {"update": "c", "updates": [{"q": {"_id": 1}, "u": inc}, {"q": {"_id": 2}, "u": inc}]},
        "update that finds nothing": {"update": "c", "updates": [{"q": {"_id": "none"}, "u": inc}]},
        "update that changes nothing": {"update": "c", "updates": [{"q": {"_id": 1}, "u": {"$set": {"s": 1}}}]},
        "update by pipeline": {"update": "c", "updates": [{"q": {"_id": 5}, "u": [{"$set": {"n": {"$add": ["$n", 1]}}}]}]},
        "replacement": {"update": "c", "updates": [{"q": {"_id": 6}, "u": {"r": 1}}]},
        "upsert that inserts": {"update": "c", "updates": [{"q": {"_id": "up1"}, "u": inc, "upsert": True}]},
        "upsert that updates": {"update": "c", "updates": [{"q": {"_id": 7}, "u": inc, "upsert": True}]},
        "two upserts of the same": {"update": "c", "updates": [{"q": {"_id": "up2"}, "u": inc, "upsert": True}, {"q": {"_id": "up2"}, "u": inc, "upsert": True}]},
        "insert of many": {"insert": "c", "documents": [{"_id": f"i{i}"} for i in range(50)]},
        "insert of many, numbered out of order": {"insert": "c", "documents": [{"_id": f"o{i}"} for i in range(300)], "stmtIds": [i * 77 % 300 for i in range(300)]},
        "insert, one of them a double": {"insert": "c", "documents": [{"_id": "j1"}, {"_id": 1}, {"_id": "j2"}], "ordered": False},
        "delete": {"delete": "c", "deletes": [{"q": {"n": 0, "_id": {"$gte": 20}}, "limit": 1}]},
        "delete of nothing": {"delete": "c", "deletes": [{"q": {"_id": "none"}, "limit": 1}]},
        "findAndModify, new": fam(3, update=inc, new=True),
        "findAndModify, old": fam(8, update=inc),
        "findAndModify by sort": fam({"n": 0, "_id": {"$gte": 30}}, update=inc, sort={"_id": -1}),
        "findAndModify, replacement": fam(9, update={"r": 2}, new=True),
        "findAndModify by pipeline": fam(10, update=[{"$set": {"n": {"$add": ["$n", 7]}}}], new=True),
        "findAndModify that removes": fam(4, remove=True),
        "findAndModify that finds nothing": fam("none", update=inc),
        "findAndModify that changes nothing": fam(11, update={"$set": {"s": 1}}, new=True),
        "findAndModify, upsert that inserts, new": fam("up3", update=inc, upsert=True, new=True),
        "findAndModify, upsert that inserts, old": fam("up4", update=inc, upsert=True),
        "findAndModify, upsert that updates": fam(12, update=inc, upsert=True, new=True),
    }

    def pick(r):
        out = {k: r.get(k) for k in ("ok", "n", "nModified", "value", "upserted", "lastErrorObject")}
        return {**out, "code": r.get("code"), "writeErrors": [(e["index"], e["code"]) for e in r.get("writeErrors", [])]}
    for how in ("again", "stepdown", "kill", "power"):
        c.app.c.drop()
        c.app.c.insert_many([{"_id": i, "n": 0, "s": 1} for i in range(40)])
        p, sent = rs.primary(), []
        for name, w in writes.items():
            cmd = {**w, "lsid": {"id": Binary(uuid.uuid4().bytes, 4)}, "txnNumber": Int64(1), "writeConcern": wc}
            answer = p.raw(cmd, "app")
            if answer["ok"] != 1 or "writeConcernError" in answer:
                return bad + [f"{name} on a healthy set answers {answer}"]
            sent.append((name, cmd, pick(answer)))
        before = list(c.app.c.find().sort("_id", 1))
        if how == "stepdown":
            try:
                admin(p, "replSetStepDown", 3, force=True)
            except PyMongoError:
                pass
            p = rs.primary(among=[s for s in rs.servers if s is not p])
        elif how == "kill":
            p.kill()
            p2 = rs.primary()
            p.start()
            p = p2
        elif how == "power":
            for s in rs.servers:
                s.power_cut(cx.R)
            rs.heal()
            p = rs.wait_healthy()
        for name, cmd, first in sent:
            r = until_leader(rs, p, cmd, "app")
            if pick(r) != first:
                bad.append(f"{name}, repeated after {how}: {pick(r) if r['ok'] == 1 else r}, first {first}")
        after = list(c.app.c.find().sort("_id", 1))
        if before != after:
            bad.append(f"writes repeated after {how} counted twice: {[x for x in after if x not in before][:4]}")
    return bad


@test("Retryable writes")
def many_upserts_of_one_document_and_each_repeated(cx):
    """Twelve clients make or change the same new document at the same moment, then each repeats its own write. Repeats answer the same and count nothing."""
    from concurrent.futures import ThreadPoolExecutor
    rs, bad, n, end = cx.set(1), [], 0, time.time() + cx.seconds
    s = rs.primary()
    s.client().app.c.create_index("u", unique=True)
    kinds = [
        lambda k: {"findAndModify": "c", "query": {"_id": k}, "update": {"$inc": {"n": 1}, "$setOnInsert": {"u": k}}, "upsert": True, "new": True},
        lambda k: {"findAndModify": "c", "query": {"_id": k}, "update": {"$inc": {"n": 1}, "$setOnInsert": {"u": k}}, "upsert": True},
        lambda k: {"findAndModify": "c", "query": {"u": k}, "update": {"$inc": {"n": 1}, "$setOnInsert": {"_id": k}}, "upsert": True, "new": True},
        lambda k: {"update": "c", "updates": [{"q": {"_id": k}, "u": {"$inc": {"n": 1}, "$setOnInsert": {"u": k}}, "upsert": True}]},
    ]
    keep = lambda r: {k: r.get(k) for k in ("ok", "code", "n", "nModified", "value", "upserted", "lastErrorObject", "writeErrors")}
    with ThreadPoolExecutor(12) as pool:
        while time.time() < end and len(bad) < 5:
            n += 1
            cmds = [{**cx.R.choice(kinds)(n), "lsid": {"id": Binary(uuid.uuid4().bytes, 4)}, "txnNumber": Int64(1)} for _ in range(12)]
            first = [keep(r) for r in pool.map(lambda c: s.raw(c, "app"), cmds)]
            before = s.client().app.c.find_one({"_id": n})
            again = [keep(r) for r in pool.map(lambda c: s.raw(c, "app"), cmds)]
            done = sum(r["ok"] == 1 and not r["writeErrors"] for r in first)
            if before["n"] != done:
                bad.append(f"{done} writes confirmed, and the document counts {before['n']}")
            if s.client().app.c.find_one({"_id": n})["n"] != before["n"] + sum(r["ok"] == 1 and not r["writeErrors"] for r, f in zip(again, first) if f["ok"] != 1 or f["writeErrors"]):
                bad.append("a repeat was counted")
            for c, x, y in zip(cmds, first, again):
                if x["ok"] == 1 and not x["writeErrors"] and x != y:
                    bad.append(f"{next(iter(c))}: first {x}, repeated {y}")
    cx.note.append(f"{n} documents")
    return bad[:5]


@test("Transactions")
def commit_repeated_after_failover(cx):
    """commitTransaction repeated at the new primary says yes again; a transaction that only the dead primary knew is over."""
    rs, bad = cx.set(3), []
    c = rs.client(w="majority")
    c.app.create_collection("c")
    wc = {"w": "majority", "wtimeout": 15000}
    for n in range(1, 7):
        lsid = {"id": Binary(uuid.uuid4().bytes, 4)}
        t = {"lsid": lsid, "txnNumber": Int64(n), "autocommit": False}
        p = rs.wait_healthy()
        committed = n % 2
        steps = [({"insert": "c", "documents": [{"_id": n}], **t, "startTransaction": True}, "app"), ({"insert": "c", "documents": [{"_id": -n}], **t}, "app")]
        for cmd, db in steps + [({"commitTransaction": 1, **t, "writeConcern": wc}, "admin")] * committed:
            r = p.raw(cmd, db)
            if r["ok"] != 1 or "writeConcernError" in r:
                return bad + [f"{next(iter(cmd))} on a healthy set answers {r}"]
        if n < 5:
            p.kill()
        else:
            try:
                admin(p, "replSetStepDown", 3, force=True)
            except PyMongoError:
                pass
        q = rs.primary(among=[s for s in rs.servers if s is not p])
        r = until_leader(rs, q, {"commitTransaction": 1, **t, "writeConcern": wc})
        if committed and r["ok"] != 1:
            bad.append(f"commit repeated at the new primary: {r['code']} {r['errmsg']}")
        elif not committed and (r["ok"] == 1 or r["code"] != 251 or "TransientTransactionError" not in r.get("errorLabels", [])):
            bad.append(f"commit of a transaction that died with the old primary: {r}, expected 251 and TransientTransactionError")
        rs.heal()
        rs.wait_healthy()
        there = c.app.c.count_documents({"_id": {"$in": [n, -n]}})
        if there != (2 if committed else 0):
            bad.append(f"{there} of 2 documents of a transaction that was {'committed' if committed else 'not committed'}")
        # and it blocks nobody
        c.app.c.update_one({"_id": n}, {"$set": {"after": 1}}, upsert=True)
    return bad
