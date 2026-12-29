"""Writes that a router sends to several shards: $merge, bulkWrite, large inserts, and documents that change their shard on the way."""
import os, uuid
from concurrent.futures import ThreadPoolExecutor
from bson import Binary, Int64
from pymongo.errors import BulkWriteError, PyMongoError
from shards import two_shards
from tests import test


@test("Sharding")
def merged_documents_without_an_id(cx):
    """$merge and $out give each document that has no _id one of its own, wherever they write: through a router and at a secondary too. None may be taken for a document whose _id is null, nor for another."""
    rs, two, bad = cx.sharded(), cx.set(2, net=False), []
    c, p = rs.client(), two.client(w=2)
    rs.admin({"shardCollection": "app.to", "key": {"_id": 1}})
    rs.admin({"shardCollection": "app.both", "key": {"k": 1}})
    at = two.secondaries()[0].client(readPreference="secondary")
    add = [{"$set": {"n": {"$add": ["$n", "$$new.n"]}}}]
    modes = [{}, {"whenMatched": "replace"}, {"whenMatched": "keepExisting"}, {"whenMatched": "fail"}, {"whenMatched": add},
             {"whenNotMatched": "discard"}, {"whenMatched": add, "whenNotMatched": "discard"}]
    for where, a, b in (("sharded", c.app, c.app.to), ("not sharded", c.app, c.app.one), ("by another key", c.app, c.app.both), ("at a secondary", at.app, p.app.one)):
        b.database.s.insert_many([{"_id": i, "k": i % 2, "n": i} for i in range(6)])
        for less in ({"$project": {"_id": 0}}, {"$unset": "_id"}):
            for o in modes:
                b.delete_many({})
                b.insert_one({"_id": None, "k": 0, "n": 50})
                try:
                    a.s.aggregate([less, {"$merge": {"into": b.name, **o}}])
                    got = sorted((d["n"], d["_id"] is None) for d in b.find())
                except PyMongoError as e:
                    got = str(e)[:300]
                want = ([] if "whenNotMatched" in o else [(i, False) for i in range(6)]) + [(50, True)]
                if got != want:
                    bad.append(f"{where}, {less}, {o}: {got}")
        a.s.aggregate([{"$unset": "_id"}, {"$out": "out"}])
        if (got := sorted(d["n"] for d in b.database.out.find())) != list(range(6)):
            bad.append(f"{where}, $out: {got}")
        b.database.s.drop()
    return bad


@test("Sharding")
def an_update_that_brings_what_to_add(cx):
    """An update whose filter does not name the shard key brings the document to add when none is found (upsertSupplied). The router adds it as it is, and changes one that is there."""
    rs, bad = cx.sharded(), []
    c = rs.client()
    two_shards(rs, c, "app.u")
    add = [{"$set": {"n": {"$add": ["$n", "$$new.n"]}}}]
    ask = lambda new, **o: rs.routers[0].raw({"update": "u", "updates": [{"q": {"g": 1}, "u": add, "c": new, "upsert": True, "upsertSupplied": True, **o}]}, "app")
    for k in (-5, 5):
        c.app.u.delete_many({})
        new = {"_id": k, "k": k, "g": 1, "n": 1}
        for n, up in ((1, True), (2, False)):
            r = ask({"new": new})
            if (r.get("n"), "upserted" in r) != (1, up) or list(c.app.u.find()) != [{**new, "n": n}]:
                bad.append(f"k {k}, time {n}: {r}, there is {list(c.app.u.find())}"[:500])
        for there in (True, False):
            if not there:
                c.app.u.delete_many({})
            before = list(c.app.u.find())
            for what, r in (("no document", ask({"x": 1})), *([("no upsert", ask({"new": new}, upsert=False))] if there else [])):
                code = r["writeErrors"][0]["code"] if r.get("writeErrors") else r.get("code")
                if code != 9 or list(c.app.u.find()) != before:
                    bad.append(f"k {k}, {what}, {'one' if there else 'none'} there: {r}"[:500])
        r = ask({"new": new}, u=[{"$set": {"k": "$$new.k", "n": 7}}], upsertSupplied=False)
        if [(d["g"], d["k"], d["n"]) for d in c.app.u.find()] != [(1, k, 7)]:
            bad.append(f"k {k}, made by the pipeline: {r}"[:500])
    return bad


@test("Sharding")
def merges_with_a_pipeline_go_in_batches(cx):
    """$merge with a pipeline sends the shards many documents at once, and each finds what it would find alone: those before it with the same key too, and none where only what is there may change."""
    rs, bad, real = cx.sharded(), [], cx.real
    c = rs.client()
    app = c.app
    two_shards(rs, c, "app.k")
    app.k.create_index({"k": 1, "_id": 1}, unique=True)
    rs.admin({"shardCollection": "app.sub", "key": {"_id.k": 1}})
    rs.spread("app.id")
    app.create_collection("one")
    add = [{"$set": {"n": {"$add": ["$n", "$$new.n"]}}}]
    calls = lambda: sum(x[k]["total"] for s in rs.sets[:2] for x in [s.primary().client().admin.command("serverStatus")["metrics"]["commands"]] for k in ("insert", "update"))

    def merge(what, into, docs, want, most=None, first=(), error=None, **o):
        """Merges docs. Then there is want, by _id, after at most so many commands to the shards."""
        app.s.drop()
        app.s.insert_many(docs)
        before, e = calls(), None
        try:
            app.s.aggregate([{"$sort": {"_id": 1}}, *first, {"$merge": {"into": into, "whenMatched": add, **o}}])
        except PyMongoError as x:
            e = x
        asked = calls() - before
        got = {str(d["_id"]): d["n"] for d in app[into].find()}
        if got != {str(k): n for k, n in want.items()} or (e and e.code) != error:
            bad.append(f"{what}, {into}: {e}, {got}"[:500])
        if e and error != 13113 and not real and str(e.details["errmsg"]).count("Plan executor error") != 1:
            bad.append(f"{what}, {into}: {e.details['errmsg']}")
        if most and not real and asked > most:
            bad.append(f"{what}, {into}: {asked} commands to the shards, not {most} at most")

    for into, on in (("k", {}), ("k", {"on": ["k", "_id"]}), ("id", {}), ("id", {"on": "_id"}), ("one", {})):
        docs = [{"_id": i, "k": i - 100, "n": i} for i in range(200)]
        app[into].delete_many({})
        merge("new", into, docs, {i: i for i in range(200)}, 2, **on)
        merge("there", into, docs, {i: 2 * i for i in range(200)}, 2, **on)
        merge("variables", into, docs, {i: i + 1 for i in range(200)}, 2, let={"q": {"$add": ["$n", 1]}}, **{**on, "whenMatched": [{"$set": {"n": "$$q"}}]})
        some = {i: i + 1 for i in range(0, 200, 2)}
        app[into].delete_many({"_id": {"$nin": list(some)}})
        for missed, code in (("discard", None), ("fail", 13113), ("insert", None)):
            some = {i: n + i for i, n in some.items()}
            merge(missed, into, docs, some if missed != "insert" else {i: some.get(i, i) for i in range(200)}, 2, error=code, whenNotMatched=missed, **on)
    # the same key again and again: the first is added as it is, the others are added to it
    for into in ("k", "one"):
        app[into].drop()
        app[into].create_index("k", unique=True)
        if into == "k":
            two_shards(rs, c, "app.k")
        docs = [{"_id": i, "k": i % 6 - 3, "n": 1} for i in range(120)]
        merge("the same key", into, docs, {i: 20 for i in range(6)}, 2, on="k")
        merge("without an _id", into, docs, {i: 40 for i in range(6)}, 2, first=[{"$unset": "_id"}], on="k")
        app[into].delete_many({"_id": {"$ne": 0}})
        merge("an _id that is taken", into, [{"_id": 0, "k": -2, "n": 1}, {"_id": 7, "k": 2, "n": 1}], {0: 40, 7: 1}, on="k", error=11000)
        app.command("collMod", into, validator={"n": {"$lt": 41}})
        merge("not valid", into, [{"_id": 7, "k": 2, "n": 1}, {"_id": 8, "k": -1, "n": 41}, {"_id": 9, "k": 1, "n": 1}], {0: 40, 7: 2, 9: 1}, on="k", error=121)
    # what one update cannot find or add
    two_shards(rs, c, "app.far")
    docs = [{"_id": i, "k": i - 3, "n": 1} for i in range(6)]
    for n in () if real else (1, 2):  # it refuses the one, and wants to change the _id in the other
        merge("not by the shard key", "far", docs, {i: n for i in range(6)}, on="_id")
        merge("by a part of _id", "sub", [{"_id": {"k": i, "j": i}, "n": 1} for i in range(6)], {str({"k": i, "j": i}): n for i in range(6)})
    return bad


@test("Sharding")
def statements_of_one_command_over_both_shards(cx):
    """Statements go to one shard and the other by turns: an ordered command ends at its first error, keeps the order around one for both, and a repeat does only what is not done."""
    rs, bad = cx.sharded(), []
    c = rs.client(w="majority")
    two_shards(rs, c, "app.b")
    at = c.app.b
    at.insert_one({"_id": 100, "k": 5})
    docs = [{"_id": i, "k": i if i // 3 % 2 else -i - 1} for i in range(20)]
    docs[10] = {"_id": 100, "k": 5}
    try:
        at.insert_many(docs)
        bad.append("a duplicate was inserted")
    except BulkWriteError as e:
        errors = [(w["index"], w["code"]) for w in e.details["writeErrors"]]
        if e.details["nInserted"] != 10 or errors != [(10, 11000)]:
            bad.append(f"ordered insert with a duplicate: n {e.details['nInserted']}, errors {errors}")
    if (got := sorted(d["_id"] for d in at.find())) != [*range(10), 100]:
        bad.append(f"ordered insert with a duplicate left {got}")

    at.delete_many({})
    at.insert_many([{"_id": k, "k": k, "v": 0} for k in (-2, -1, 1, 2)])
    one = lambda k, u: {"q": {"k": k}, "u": u}
    r = c.app.command({"update": "b", "updates": [one(-1, {"$set": {"v": 1}}), {"q": {}, "u": [{"$set": {"v": {"$add": [{"$multiply": ["$v", 10]}, 1]}}}], "multi": True},
                                                  one(1, {"$inc": {"v": 5}}), one(-1, {"$inc": {"v": 2}})]})
    got = {d["_id"]: d["v"] for d in at.find()}
    if (r["n"], r["nModified"]) != (7, 7) or got != {-2: 1, -1: 13, 1: 6, 2: 1}:
        bad.append(f"one update for both shards between others: n {r['n']}, {r['nModified']} modified, {got}")

    # it speaks of a stage of a pipeline, but fails alone
    at.insert_one({"_id": "$merge", "k": 4, "v": "x"})
    r = c.app.command({"update": "b", "updates": [one(k, {"$inc": {"v": 1}}) for k in (1, 4)]}, check=False)
    if r["ok"] != 1 or r["n"] != 1 or [e["code"] for e in r["writeErrors"]] != [14]:
        bad.append(f"an update that fails after another one: {r}")

    keys = [-1, 1, -2, -3, 2, 3, -4, 4]
    ids = [6, 2, 7, 0, 5, 1, 4, 3]
    for name, field, all_ in (("insert", "documents", [{"_id": 10 + k, "k": 10 * k, "v": 1} for k in keys]),
                              ("update", "updates", [one(10 * k, {"$inc": {"v": 1}}) for k in keys])):
        cmd = {name: "b", "lsid": {"id": Binary(uuid.uuid4().bytes, 4)}, "txnNumber": Int64(1)}
        for i, part in ((0, 4), (1, 8), (0, 8)):
            r = rs.routers[i].raw({**cmd, field: all_[:part], "stmtIds": ids[:part]}, "app")
            if r["ok"] != 1 or r.get("writeErrors") or r["n"] != part:
                bad.append(f"{name} of the first {part}, numbered: {r}"[:400])
    got = {d["_id"]: d["v"] for d in at.find({"k": {"$in": [10 * k for k in keys]}})}
    if got != {10 + k: 2 for k in keys}:
        bad.append(f"inserted and updated once each, repeats included: {got}")
    return bad


@test("Sharding")
def a_large_ordered_insert_costs_its_router_little(cx):
    """By a hashed key, an ordered insert goes to the shards a few documents at a time. What is still to go must not be gone over each time."""
    rs, n = cx.sharded(), 100000
    rs.admin({"shardCollection": "app.c", "key": {"_id": "hashed"}})
    router = rs.routers[0]

    def cpu():
        with open(f"/proc/{router.process.pid}/stat") as f:
            fields = f.read().rsplit(") ", 1)[1].split()
        return (int(fields[11]) + int(fields[12])) / os.sysconf("SC_CLK_TCK")

    with router.client(socketTimeoutMS=300000) as c:
        c.app.c.insert_one({"_id": -1})
        before = cpu()
        c.app.c.insert_many([{"_id": i} for i in range(n)])
        took, count = cpu() - before, c.app.c.count_documents({})
    cx.note.append(f"the router worked {took:.1f} s")
    bad = [f"{count} documents, {n + 1} were inserted"] if count != n + 1 else []
    # 2 to 3 s on 4 busy cores, about 18 s when the list of what is left is rebuilt after each command
    if not cx.real and took > 8:
        bad.append(f"the router worked {took:.1f} s for an ordered insert of {n} documents")
    return bad


def bulk(ops, names=("app.b",), **more):
    """A bulkWrite as a driver sends it: it may be repeated, and only errors are listed."""
    return {"bulkWrite": 1, "ops": ops, "nsInfo": [{"ns": n} for n in names], "errorsOnly": True, "lsid": {"id": Binary(uuid.uuid4().bytes, 4)}, "txnNumber": Int64(1), **more}


def told(r):
    """What a bulkWrite answered: matched, modified, upserted and deleted, and the errors."""
    return [r.get(f"n{k}") for k in ("Matched", "Modified", "Upserted", "Deleted")], [(e["idx"], e["code"]) for e in r.get("cursor", {}).get("firstBatch", []) if not e["ok"]] if r["ok"] else r


@test("Sharding")
def shard_keys_changed_by_one_bulk_write(cx):
    """Several operations of one bulkWrite each give a document to the other shard. Repeated through another router, none is done again."""
    rs, bad = cx.sharded(), []
    c = rs.client(w="majority")
    two_shards(rs, c, "app.b")
    to = lambda i, k: {"update": 0, "filter": {"_id": i, "k": i}, "updateMods": {"$set": {"k": k}, "$inc": {"v": 1}}}
    for ordered in (True, False):
        for more in ({}, {"stmtIds": [7, 0, 5, 1]}):
            c.app.b.delete_many({})
            c.app.b.insert_many([{"_id": i, "k": i, "v": 0} for i in range(1, 5)])
            cmd = bulk([to(1, 10), to(2, -2), to(3, -3), to(4, -4)], ordered=ordered, **more)
            for i in (0, 1):
                r = told(rs.routers[i].raw(cmd))
                got = {d["_id"]: (d["k"], d["v"]) for d in c.app.b.find()}
                if r != ([4, 4, 0, 0], []) or got != {1: (10, 1), 2: (-2, 1), 3: (-3, 1), 4: (-4, 1)}:
                    bad.append(f"ordered {ordered}, {more}, time {i + 1}: {r}, {got}"[:400])
    return bad


@test("Sharding")
def operations_of_one_bulk_write_go_together(cx):
    """Neighbouring updates or deletes of a bulkWrite go to a shard in one command when only errors are listed. All ends as it does one at a time, also repeated, in a transaction, and with a shard dead."""
    rs, bad = cx.sharded(), []
    c, router = rs.client(w="majority"), rs.routers[0]
    two_shards(rs, c, "app.b")
    names, on = ("app.b", "app.u"), [s.primary().client() for s in rs.sets[:2]]
    received = lambda: sum(s.admin.command("serverStatus")["metrics"]["commands"][k]["total"] for s in on for k in ("update", "delete"))
    see = lambda: {(n, d["k"], d["_id"], d["v"]) for n in names for d in c.app[n[4:]].find()}
    up = lambda k, u={"$inc": {"v": 1}}, at=0, **more: {"update": at, "filter": {"k": k}, "updateMods": u, **more}
    gone = lambda k, **more: {"delete": 0, "filter": {"k": k}, **more}
    ten, text = {"$inc": {"v": 10}}, {"$inc": {"s": 1}}
    amid = lambda x: [up(1), up(2), x, up(3), up(4)]
    move = lambda i: [up(k) for k in range(1, i + 1)] + [up(5, {"$set": {"k": -50}})] + [up(k) for k in range(i + 1, 5)]
    # the operations, how many commands they take when ordered and when not, and what fails
    cases = {
        "one shard": ([up(k) for k in range(1, 9)], (1, 1), []),
        "both shards": ([up(k) for k in (1, 2, -1, -2, 3)], (3, 2), []),
        "unsharded": ([up(k, at=1) for k in (1, 2, -1, -2, 3)], (1, 1), []),
        "deletes": ([gone(k) for k in (1, 2, 99, 3)], (1, 1), []),
        "upserts": ([up(1), *[up(k, {**ten, "$setOnInsert": {"_id": k}}, upsert=True) for k in (20, 2)], up(99), up(21, {"$set": {"_id": 21}, **ten}, upsert=True)], (1, 1), []),
        "an update of many": (amid(up({"$gt": 6}, ten, multi=True)), (3, 3), []),
        "a pipeline": (amid(up(5, [{"$set": {"v": {"$add": ["$v", 10]}}}])), (3, 3), []),
        "a collation": (amid(up(5, ten, collation={"locale": "en", "strength": 2})), (3, 3), []),
        "no update": (amid(up(5, {"$inc": {"v": "x"}})), (2, 3), [(2, 14)]),
        "a delete of many": ([gone(1), gone(2), gone({"$gt": 6}, multi=True), gone(3), gone(4)], (3, 3), []),
        "a delete between": (amid(gone(8)), (3, 3), []),
        "another collection": (amid(up(5, at=1)), (3, 3), []),
        "an error": (amid(up(5, text)), (1, 1), [(2, 14)]),
        "two errors": ([up(1), up(5, text), up(2), up(7, text)], (1, 1), [(1, 14), (3, 14)]),
        "an error that quotes a stage": (amid(up(6, text)), (1, 1), [(2, 14)]),
        **{f"a move behind {i}": (move(i), None, []) for i in (0, 2, 4)},
        "two moves": (move(1) + [up(6, {"$set": {"k": -60}}), up(7)], None, []),
    }
    for name, (ops, commands, errors) in cases.items():
        for ordered, how in ((o, h) for o in (True, False) for h in ("plain", "repeated", "transaction")):
            if how == "repeated" and any(x.get("multi") for x in ops):
                continue
            ends, stops, what = [], ordered or how == "transaction", f"{name}, ordered {ordered}, {how}"
            for only in (False, True):
                for n in names:
                    c.app[n[4:]].delete_many({})
                    c.app[n[4:]].insert_many([{"_id": "$merge" if k == 6 else k, "k": k, "v": 0, "s": "x"} for k in range(-8, 9)])
                cmd = bulk(ops, names, ordered=ordered, errorsOnly=only, **({"autocommit": False, "startTransaction": True} if how == "transaction" else {}))
                if how == "plain":
                    del cmd["txnNumber"]
                before = received()
                r = router.raw(cmd)
                took, listed = received() - before, len(r["cursor"]["firstBatch"]) if r["ok"] else r
                end = [told(r)]
                if how == "transaction":
                    end.append(router.raw({"commitTransaction": 1, "autocommit": False, **{k: cmd[k] for k in ("lsid", "txnNumber")}})["ok"])
                ends.append([*end, see()])
                if how == "repeated" and [told(rs.routers[1].raw(cmd)), see()] != ends[-1]:
                    bad.append(f"{what}: repeated, it gives something else")
                done = errors[0][0] + 1 if errors and stops else len(ops)
                if listed != (len(end[0][1]) if only else done) and commands:
                    bad.append(f"{what}, errorsOnly {only}: {listed} listed")
                if only and commands and took != commands[not stops]:
                    bad.append(f"{what}: {took} commands, not {commands}")
            # a document moves in a transaction or by a write that may be repeated
            want = errors if commands or how != "plain" else [(i, 20) for i, x in enumerate(ops) if "$set" in x["updateMods"]]
            want = want[:1] if stops else want
            if ends[0] != ends[1] or ends[1][0][1] != want:
                (*a, x), (*b, y) = ends
                bad.append(f"{what}: one at a time {a}, together {b}, expected {want}, only the first left {x - y}, only the second {y - x}"[:900])

    before, v = received(), lambda: [d["v"] for d in c.app.u.find({"k": {"$in": [1, 2, 3]}})]
    was = v()
    router.raw(bulk([up(k, at=1) for k in (1, 2, 3)], names, errorsOnly=False, writeConcern={"w": 0}))
    if received() - before != 1 or v() != [n + 1 for n in was]:
        bad.append(f"w: 0 took {received() - before} commands, {was} became {v()}")
    on_right = c.config.chunks.find_one({"min": {"k": 0}})["shard"]
    c.app.b.update_many({}, {"$set": {"v": 0}})
    lost = next(s for s in rs.sets[:2] if s.name != on_right).primary()
    lost.kill()
    turns = ((1, -1, 2, -2), False, [1, 3]), ((1, 2, -1, -2, 3), True, [2])
    with ThreadPoolExecutor() as pool:  # the router may look for a primary for 20 s
        for (ops, ordered, errors), r in zip(turns, pool.map(lambda t: told(c.admin.command({k: x for k, x in bulk([up(k) for k in t[0]], ordered=t[1]).items() if k not in ("lsid", "txnNumber")})), turns)):
            if r[0] != [2, 2, 0, 0] or [e[0] for e in r[1]] != errors:
                bad.append(f"with a shard dead, ordered {ordered}: {r}")
    if [d["v"] for d in c.app.b.find({"k": {"$in": [1, 2, 3]}}).sort("k")] != [2, 2, 0]:
        bad.append("with a shard dead, the other one did something else")
    lost.start()
    return bad
