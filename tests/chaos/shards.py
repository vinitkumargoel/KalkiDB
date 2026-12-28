"""Sharded collections without transactions: pieces move and split, and servers die, while clients write and read."""
import collections
import os
import random
import threading
import time
import uuid
from concurrent.futures import ThreadPoolExecutor

from bson import Binary, Code, Decimal128, Int64
from pymongo import ReturnDocument, UpdateOne
from pymongo.errors import BulkWriteError, PyMongoError
from pymongo.read_concern import ReadConcern

import load
from tests import test

NAMES = {"app.ranged": {"k": 1}, "app.hashed": {"_id": "hashed"}}
KEYS = 600  # each writer owns every WRITERS-th of them, so it knows what must be there
WRITERS = 8
KINDS = ("change", "by _id", "push", "replace", "modify", "bulk", "delete", "insert")
RACES = {None, 87, 96, 117, 46, 63, 13388, 150, 70, 133, 236, 334, 292, 20}  # somebody else moves or splits the same piece


class Pieces:
    """Writers that remember what they wrote, and readers that must see every still document once."""

    def __init__(self, cx, rs, dying):
        self.cx, self.rs, self.dying, self.stop = cx, rs, dying, False
        self.bad, self.count = [], collections.Counter()
        for n, key in NAMES.items():
            rs.admin({"shardCollection": n, "key": key, **({"numInitialChunks": 4} if "hashed" in key.values() else {})})
        c = rs.client(w="majority")
        self.may = {}  # (collection, _id): the states it may be in, more than one after an answer that was lost
        for n in NAMES:
            docs = [{"_id": i, "k": i, "n": 0, "l": []} for i in range(KEYS)]
            still = [{"_id": KEYS + i, "k": i % KEYS + 0.5, "still": True, "x": "x" * 200} for i in range(KEYS)]
            c.app[n[4:]].insert_many(docs + still)
            c.app[n[4:]].create_index("n")
            self.may.update({(n, d["_id"]): [d] for d in docs})
        for at in range(100, KEYS, 100):
            rs.admin({"split": "app.ranged", "middle": {"k": at}})
        c.close()
        self.threads = [threading.Thread(target=self.guard, args=(f, i), daemon=True) for f, k in ((self.write, WRITERS), (self.read, 3)) for i in range(k)]
        for t in self.threads:
            t.start()

    def guard(self, f, i):
        c = self.rs.client(w="majority")
        R = random.Random(f"{self.cx.seed} {f.__name__} {i}")
        while not self.stop and len(self.bad) < 5:
            try:
                f(c, R, i)
            except PyMongoError as e:
                self.count["error"] += 1
                if not self.dying or getattr(e, "code", None) not in load.TROUBLE | {None}:
                    self.bad.append(f"{f.__name__}: {e!r}"[:400])
                time.sleep(0.05)
            except Exception as e:
                self.bad.append(f"{f.__name__}: {e!r}"[:400])
        c.close()

    def write(self, c, R, i):
        name, id_ = R.choice(list(NAMES)), R.randrange(KEYS // WRITERS) * WRITERS + i
        at, x, key = c.app[name[4:]], R.randrange(10**9), {"_id": id_, "k": id_}
        old = self.may[name, id_]
        kind = R.choice(KINDS)
        inc = lambda d: d and {**d, "n": d["n"] + 1}
        push = lambda d: d and {**d, "n": d["n"] + 1, "l": (d["l"] + [x])[-20:]}
        do, then = {
            "change": (lambda: at.update_one(key, {"$inc": {"n": 1}}).matched_count, inc),
            "by _id": (lambda: at.update_one({"_id": id_}, {"$inc": {"n": 1}}).matched_count, inc),
            "push": (lambda: at.update_one(key, {"$inc": {"n": 1}, "$push": {"l": {"$each": [x], "$slice": -20}}}).matched_count, push),
            "replace": (lambda: at.replace_one(key, {"k": id_, "n": x, "l": []}).matched_count, lambda d: d and {**key, "n": x, "l": []}),
            "modify": (lambda: at.find_one_and_update(key, {"$inc": {"n": 1}}, return_document=ReturnDocument.AFTER), inc),
            "bulk": (lambda: at.bulk_write([UpdateOne(key, {"$inc": {"n": 1}}), UpdateOne(key, {"$inc": {"n": 1}})]).matched_count == 2, lambda d: inc(inc(d))),
            "delete": (lambda: at.delete_one(key).deleted_count, lambda d: None),
            "insert": (lambda: at.update_one(key, {"$setOnInsert": {"n": x, "l": []}}, upsert=True).matched_count, lambda d: d or {**key, "n": x, "l": []}),
        }[kind]
        new = [then(d) for d in old]
        self.may[name, id_] = old + new + ([inc(d) for d in old] if kind == "bulk" else [])  # until the answer is here
        got = do()
        fits = [i for i, d in enumerate(old) if (got == new[i] if kind == "modify" else got == (d is not None))]
        if not fits:
            self.bad.append(f"{name}, '{kind}' of {id_} answers {got}, the document was one of {old[:4]}"[:600])
            new, fits = [at.find_one(key)], [0]  # one report is enough
        self.may[name, id_] = [new[i] for i in fits]
        self.count[kind] += 1
        if R.random() < 0.3:
            seen = at.find_one(key)
            if seen not in self.may[name, id_]:
                self.bad.append(f"{name}: read {seen} after '{kind}', it must be one of {self.may[name, id_][:4]}"[:600])
            self.may[name, id_] = [seen]

    def read(self, c, R, i):
        """The still documents, slowly, so that pieces move and are cleaned up behind the cursor."""
        name = R.choice(list(NAMES))
        at, how = c.app[name[4:]], R.choice(["find", "sorted", "count", "group"])
        if how in ("find", "sorted"):
            cur = at.find({"still": True}, batch_size=R.choice([20, 101, 1000]))
            got = []
            for d in cur.sort("k") if how == "sorted" else cur:
                got.append(d["_id"])
                if R.random() < 0.01:
                    time.sleep(0.05)
            twice = [k for k, n in collections.Counter(got).items() if n > 1]
            if len(got) != KEYS or twice:
                self.bad.append(f"{name}, {how}: {len(got)} of {KEYS} still documents, twice {twice[:5]}, missing {sorted(set(range(KEYS, 2 * KEYS)) - set(got))[:5]}")
        else:
            n = at.count_documents({"still": True}) if how == "count" else next(at.aggregate([{"$match": {"still": True}}, {"$group": {"_id": None, "n": {"$sum": 1}}}]), {"n": 0})["n"]
            if n != KEYS:
                self.bad.append(f"{name}, {how}: {n} still documents, there are {KEYS}")
        self.count[f"read: {how}"] += 1

    def change(self, R):
        """Moves, splits or joins a random piece."""
        c = self.rs.routers[R.randrange(2)].client()
        name = R.choice(list(NAMES))
        try:
            all_ = list(c.config.chunks.find({"uuid": c.config.collections.find_one({"_id": name})["uuid"]}).sort("min", 1))
            k = R.choice(all_)
            kind = "split" if len(all_) < 5 else R.choice(["move", "move", "move", "split", "join"] if len(all_) < 14 else ["move", "join"])
            if kind == "move":
                c.admin.command({"moveChunk": name, "bounds": [k["min"], k["max"]], "to": "shard1" if k["shard"] == "shard0" else "shard0"})
            elif kind == "split":
                c.admin.command({"split": name, "bounds": [k["min"], k["max"]]})
            else:
                a, b = R.choice(list(zip(all_, all_[1:])))
                if a["shard"] != b["shard"]:
                    return
                c.admin.command({"mergeChunks": name, "bounds": [a["min"], b["max"]]})
            self.count[kind] += 1
        except PyMongoError as e:
            if getattr(e, "code", None) not in RACES | (load.TROUBLE if self.dying else set()):
                self.bad.append(f"{kind} of a piece of {name}, {k['min']} to {k['max']}: {e!r}"[:300])
                return
            self.count["no change"] += 1

    def judge(self):
        self.stop = True
        for t in self.threads:
            t.join(60)
            if t.is_alive():
                self.bad.append("a client still waits after a minute")
        bad, c = self.bad[:5], self.rs.client()
        for n in NAMES:
            there = {d["_id"]: d for d in c.app[n[4:]].find()}
            wrong = [(i, there.get(i), self.may[n, i][:3]) for i in range(KEYS) if there.get(i) not in self.may[n, i]]
            if wrong:
                bad.append(f"{n}: {len(wrong)} documents differ from what was confirmed, like {wrong[0]}"[:900])
            if len([i for i in there if i >= KEYS]) != KEYS:
                bad.append(f"{n}: still documents are gone")
        # a cursor that a killed router left behind keeps what it may still read, for ten minutes
        for s in self.rs.sets[:2] if self.dying else []:
            s.primary().client().admin.command("killAllSessions", [])
        # each document lies on one shard only, once what moved away is cleaned up
        for n in NAMES:
            end = time.time() + 40
            while True:
                on = [[d["_id"] for d in s.primary().client().app[n[4:]].find({}, {"_id": 1})] for s in self.rs.sets[:2]]
                both = set(on[0]) & set(on[1])
                want = c.app[n[4:]].count_documents({})
                if not both and sum(map(len, on)) == want:
                    break
                if time.time() > end:
                    left = [(s.name, list(s.primary().client().config.rangeDeletions.find()), s.primary().client().admin.command("serverStatus")["metrics"]["cursor"]["open"]) for s in self.rs.sets[:2]]
                    bad.append(f"{n}: {len(both)} documents are on both shards, {sum(map(len, on))} on the shards and {want} through the router; still to clean and open cursors: {left}")
                    break
                time.sleep(0.5)
            for s in self.rs.sets[:2]:
                v = s.primary().client().app.command("validate", n[4:], full=True)
                if not v["valid"]:
                    bad.append(f"{n} is damaged on {s.name}: {v.get('errors')}"[:300])
        self.cx.note.append(str(dict(self.count)))
        least = [k for k in (*KINDS, "move", "split") if not self.count[k]]
        return bad + ([f"too little happened, no {least}"] if least else [])


def run(cx, trouble=None, every=(0, 0.3), **o):
    rs = cx.sharded(**o)
    p, end = Pieces(cx, rs, trouble is not None), time.time() + cx.seconds
    while time.time() < end and len(p.bad) < 5:
        if trouble:
            trouble(rs, p)
        else:
            p.change(cx.R)
        time.sleep(cx.R.uniform(*every))
    if trouble:
        rs.heal()
        for r in rs.sets:
            r.wait_healthy()
        time.sleep(2)
    return p.judge()


@test("Sharding")
def pieces_move_under_load(cx):
    """Pieces move, split and join all the time. Every write must be counted once, and every reader must see each still document once."""
    return run(cx)


@test("Sharding")
def a_deep_skip_takes_few_round_trips(cx):
    """What a router skips comes from the shards in larger batches, and a find with $skip, $limit and any batch size still gives the right documents."""
    rs, bad = cx.sharded(), []
    c = rs.client()
    two_shards(rs, c, "app.s")
    at = c.app.s
    at.insert_many([{"_id": i, "k": i if i % 2 else -i - 1, "o": i * 7919 % 12000, "pad": "x" * 200} for i in range(12000)])
    on = [s.primary().client().app for s in rs.sets[:2]]
    for sort in [("_id", 1)], None:
        for d in on:
            d.command("profile", 0)
            d.system.profile.drop()
            d.command("profile", 2)
        got = [d["_id"] for d in at.find(sort=sort).skip(10000).limit(10)]
        n = sum(d.system.profile.count_documents({"op": "getmore", "ns": "app.s"}) for d in on)
        cx.note.append(f"{n} getMores")
        if len(set(got)) != 10 or sort and got != list(range(10000, 10010)):
            bad.append(f"sort {sort}, skip 10000: {got}")
        if not os.path.isdir(cx.binary) and not 0 < n <= 30:  # 98 when each batch has 101 documents
            bad.append(f"sort {sort}, skip 10000: {n} getMores")
    for d in on:
        d.command("profile", 0)

    # all of the first filter is on both shards, all of the second on one
    small = {"_id": {"$lt": 700}}
    for q, ids in (small, range(700)), ({**small, "k": {"$gt": 0}}, range(1, 700, 2)):
        for sort in [("_id", 1)], [("o", -1)], None:
            want = sorted(ids, key=lambda i: -(i * 7919 % 12000)) if sort and sort[0][0] == "o" else list(ids)
            for skip in 0, 1, 101, 333, len(want) - 1, len(want), 5000:
                for limit in 0, 1, 150:
                    for size in 0, 1, 7, 101, 1000:
                        got = [d["_id"] for d in at.find(q, sort=sort, skip=skip, limit=limit, batch_size=size)]
                        right = want[skip:][:limit or None]
                        if got != right if sort else (len(got), len(set(got) & set(want))) != (len(right), len(right)):
                            bad.append(f"{q}, sort {sort}, skip {skip}, limit {limit}, batches of {size}: {len(got)} documents, {got[:5]}, expected {len(right)}, {right[:5]}"[:400])
    return bad[:5]


@test("Sharding")
def pieces_move_while_servers_die(cx):
    """The same, while shards, the config server and routers are killed or lose power, often in the middle of a move."""
    def trouble(rs, p):
        s = cx.R.choice(rs.servers)
        mover = threading.Thread(target=lambda: p.change(random.Random(cx.R.random())))
        if cx.R.random() < 0.7:
            mover.start()
            time.sleep(cx.R.uniform(0, 0.3))
        if s.disk and cx.R.random() < 0.6:
            s.power_cut(cx.R)
        else:
            s.kill()
        time.sleep(cx.R.choice([0, 0.3, 1]))
        s.start()
        if mover.ident:
            mover.join(40)
        for _ in range(cx.R.randrange(3)):
            p.change(cx.R)
    return run(cx, trouble, every=(0.2, 1), disk_mb=1500)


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
    rs, bad, real = cx.sharded(), [], os.path.isdir(cx.binary)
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
def merges_that_add_while_pieces_move(cx):
    """Several $merge add to the same documents, and others race to be the first to insert them, while pieces move. Each addition counts once."""
    rs, bad, stop, count = cx.sharded(), [], threading.Event(), collections.Counter()
    c = rs.client(w="majority")
    c.app.sum.create_index("k", unique=True)
    two_shards(rs, c, "app.sum")
    c.app.s.insert_many([{"_id": i, "k": i - 150, "n": 1} for i in range(300)])
    add = [{"$set": {"n": {"$add": ["$n", "$$new.n"]}}}]

    def move():
        while not stop.is_set():
            on = c.config.chunks.find_one({"min": {"k": 0}})["shard"]
            try:
                rs.admin({"moveChunk": "app.sum", "find": {"k": 1}, "to": "shard1" if on == "shard0" else "shard0"})
                count["moves"] += 1
            except PyMongoError as e:
                if getattr(e, "code", None) not in RACES:
                    bad.append(f"a move: {e!r}"[:300])
                    return
            time.sleep(0.05)

    def merge(i, into, end, **o):
        k = rs.routers[i % 2].client(w="majority")
        while not bad:
            try:
                k.app.s.aggregate([{"$unset": "_id"}, {"$merge": {"into": into, "on": "k", "whenMatched": add, **o}}])
                done[i] += 1
            except PyMongoError as e:
                bad.append(f"{into}: {e!r}"[:400])
            if time.time() > end:
                break
        k.close()

    def together(into, end):
        ts = [threading.Thread(target=merge, args=(i, into, end)) for i in range(4)]
        [t.start() for t in ts]
        [t.join() for t in ts]
        got = collections.Counter(d["n"] for d in c.app[into].find())
        if got != {sum(done): 300}:
            bad.append(f"{into}: {sum(done)} merges of 300 documents, there are {dict(got.most_common(5))}")
        count[into[:3]] += sum(done)

    mover, done = threading.Thread(target=move), [0] * 4
    mover.start()
    try:
        together("sum", time.time() + cx.seconds)
    finally:
        stop.set()
        mover.join()
    end, n = time.time() + cx.seconds / 3, 0
    while time.time() < end and not bad:
        n, done = n + 1, [0] * 4
        c.app[f"new{n}"].create_index("k", unique=True)
        if n % 2:
            two_shards(rs, c, f"app.new{n}")
        together(f"new{n}", 0)
    cx.note.append(f"{dict(count)}, {n} races")
    return bad + ([] if count["moves"] and n else ["too little happened"])


@test("Sharding")
def writes_repeated_after_their_piece_moved(cx):
    """A driver repeats a write whose answer was lost, through another router, after the document went to the other shard, there and back. It is done once."""
    rs, bad = cx.sharded(), []
    c = rs.client()
    rs.admin({"shardCollection": "app.r", "key": {"k": 1}})
    rs.admin({"split": "app.r", "middle": {"k": 0}})
    c.app.r.insert_many([{"_id": i, "k": i, "n": 0} for i in range(-10, 1000)])
    one = {"$inc": {"n": 1}}
    parts = ("ok", "code", "n", "nModified", "value", "writeErrors", "upserted")
    for turn in range(3):
        at = turn * 100
        key = lambda i: {"_id": at + i, "k": at + i}
        cmds = {
            "update": {"update": "r", "updates": [{"q": key(1), "u": one}]},
            "two updates": {"update": "r", "updates": [{"q": key(2), "u": one}, {"q": key(3), "u": one}]},
            "pipeline": {"update": "r", "updates": [{"q": key(4), "u": [{"$set": {"n": {"$add": ["$n", 1]}}}]}]},
            "modify, new": {"findAndModify": "r", "query": key(5), "update": one, "new": True},
            "modify, old": {"findAndModify": "r", "query": key(6), "update": one},
            "modify, remove": {"findAndModify": "r", "query": key(7), "remove": True},
            "delete": {"delete": "r", "deletes": [{"q": key(8), "limit": 1}]},
            "insert": {"insert": "r", "documents": [{"_id": 2000 + at + i, "k": 2000 + at + i, "n": 1} for i in (0, 1)]},
            "upsert": {"update": "r", "updates": [{"q": {"_id": 3000 + at, "k": 3000 + at}, "u": one, "upsert": True}]},
            **{f"insert into both pieces, {name}": {"insert": "r", "documents": [{"_id": k, "k": k, "n": 1} for i in range(200) for k in (base + at * 10 + i, -base - at * 10 - i)], **more}
               for name, base, more in (("in order", 10000, {}), ("numbered backwards", 20000, {"stmtIds": list(range(399, -1, -1))}))},
        }
        cmds = {k: {**v, "lsid": {"id": Binary(uuid.uuid4().bytes, 4)}, "txnNumber": Int64(1)} for k, v in cmds.items()}
        first = {k: {p: r.get(p) for p in parts} for k, r in ((k, rs.routers[0].raw(v, "app")) for k, v in cmds.items())}
        bad += [f"{k}: {r}" for k, r in first.items() if r["ok"] != 1 or r["writeErrors"]]
        want = list(c.app.r.find({"k": {"$gte": at}}).sort("k"))
        for _ in range(turn + 1):
            on = c.config.chunks.find_one({"min": {"k": 0}})["shard"]
            rs.admin({"moveChunk": "app.r", "find": {"k": 1}, "to": "shard1" if on == "shard0" else "shard0", "_waitForDelete": True})
        for k, cmd in cmds.items():
            r = rs.routers[1].raw(cmd, "app")
            if (r := {p: r.get(p) for p in parts}) != first[k]:
                bad.append(f"{k}, repeated after {turn + 1} moves: first {first[k]}, then {r}"[:400])
        got = list(c.app.r.find({"k": {"$gte": at}}).sort("k"))
        if got != want:
            bad.append(f"after {turn + 1} moves the repeats changed {[b for b in got if b not in want][:4]}, gone {[a['_id'] for a in want if a['_id'] not in {b['_id'] for b in got}]}")
    return bad


@test("Sharding")
def a_cursor_keeps_the_options_it_was_opened_with(cx):
    """What a router reads and writes for a later batch goes by the options of the cursor's own command, whatever its threads did in between."""
    from pymongo import ReadPreference, WriteConcern

    rs, bad = cx.sharded(), []
    c = rs.routers[0].client()
    two_shards(rs, c, "app.c")
    two_shards(rs, c, "app.o")
    for name in "c", "u":
        c.app[name].insert_many([{"_id": i, "k": i if i % 2 else -i - 1, "a": 1} for i in range(300)])
    c.app.o.insert_one({"_id": 0, "k": 1, "a": 1, "n": 0})
    by, o = {"$sort": {"_id": 1}}, c.app.o
    c.app.command({"create": "v", "viewOn": "c", "pipeline": [by, {"$lookup": {"from": "o", "localField": "a", "foreignField": "a", "as": "j"}}]})
    stages = {
        "$lookup": ("c", [by, {"$lookup": {"from": "o", "localField": "a", "foreignField": "a", "as": "j"}}]),
        "$lookup in a view": ("v", []),
        "$graphLookup": ("c", [by, {"$graphLookup": {"from": "o", "startWith": "$a", "connectFromField": "none", "connectToField": "a", "as": "j"}}]),
        "$unionWith": ("c", [by, {"$unionWith": {"coll": "o", "pipeline": [{"$set": {"j": [{"n": "$n"}]}}]}}]),
        "$unionWith of an unsharded one": ("u", [by, {"$unionWith": {"coll": "o", "pipeline": [{"$set": {"j": [{"n": "$n"}]}}]}}]),
    }

    def between():
        """What others have the same router do."""
        o.update_one({"_id": 0}, {"$inc": {"n": 1}})
        list(c.app.c.find({}, comment="another").limit(1))
        with c.start_session(snapshot=True) as s:
            list(c.app.c.aggregate([{"$limit": 1}], session=s))
        with c.start_session() as s, s.start_transaction():
            c.app.c.find_one({"k": 1}, session=s)
        o.update_one({"_id": 0}, {"$inc": {"n": 1}})

    def seen(docs):
        return sorted({x["n"] for d in docs for x in d.get("j", [])})

    for what, (name, p) in stages.items():
        for how in ("no session", "snapshot", *["transaction"] * (what in ("$lookup", "$graphLookup"))) * 2:
            try:
                n = o.find_one()["n"]
                with c.start_session(snapshot=how == "snapshot") as s:
                    if how == "transaction":
                        s.start_transaction()
                        c.app.o.insert_one({"_id": 1, "k": -1, "a": 1, "n": -1}, session=s)
                    cur = c.app[name].aggregate(p, batchSize=2, session=None if how == "no session" else s)
                    docs = [next(cur)]
                    between()
                    docs += cur
                    if how == "transaction":
                        s.abort_transaction()
                got, want = seen(docs), {"snapshot": [n], "transaction": [-1]}.get(how)
                if not got or want and (got if how == "snapshot" else got[:1]) != want:
                    bad.append(f"{what}, {how}: saw {got}, n was {n} at first")
            except PyMongoError as e:
                bad.append(f"{what}, {how}: {str(e)[:200]}")

    # what the shards are asked for a later batch
    on = [s.primary().client().app for s in rs.sets[:2]]
    for own in None, "of the batch":
        with c.start_session() as s:
            r = c.app.command("aggregate", "c", pipeline=stages["$lookup"][1], cursor={"batchSize": 2}, comment="mine", readConcern={"level": "majority"}, session=s, read_preference=ReadPreference.SECONDARY_PREFERRED)
            between()
            for d in on:
                d.command("profile", 2)
            try:
                c.app.command({"getMore": Int64(r["cursor"]["id"]), "collection": "c", **({"comment": own} if own else {})}, session=s)
            except PyMongoError as e:
                bad.append(f"a later batch, its comment {own}: {str(e)[:200]}")
            asked = [x["command"] for d in on for x in d.system.profile.find({"ns": "app.o"})]
            for d in on:
                d.command("profile", 0)
                d.system.profile.drop()
            got = {(x.get("comment"), x.get("readConcern", {}).get("level"), x.get("$readPreference", {}).get("mode"), x.get("lsid", {}).get("id") == s.session_id["id"], "txnNumber" in x) for x in asked}
            if got != {(own or "mine", "majority", "secondaryPreferred", True, False)}:
                bad.append(f"a later batch, its comment {own}, asked with {got or 'nothing'}")

    # nothing is written before the first batch that is asked for
    for w, stage in ((w, stage) for stage in ({"$merge": "m"}, {"$out": "x"}) for w in (1, 3)):
        r = c.app.command("aggregate", "c", pipeline=[by, {"$limit": 5}, stage], cursor={"batchSize": 0}, writeConcern={"w": w, "wtimeout": 100})
        c.app.w.with_options(write_concern=WriteConcern(4 - w, wtimeout=100)).aggregate([{"$merge": "none"}])
        try:
            c.app.command({"getMore": Int64(r["cursor"]["id"]), "collection": "c"})
            failed = None
        except PyMongoError as e:
            failed = e.code
        if (failed is None) != (w == 1):
            bad.append(f"{stage} with w: {w} in a later batch: error {failed}")
    return bad


@test("Sharding")
def statements_and_pipelines_keep_their_collation_and_variables(cx):
    """Where the router compares or computes by itself, it goes by the statement's own collation and by the command's variables."""
    rs, bad = cx.sharded(), []
    c = rs.client()
    two_shards(rs, c, "app.s")
    s = c.app.s
    mine, other = {"q": {"g": 1}, "u": {"$set": {"hit": 1}}, "sort": {"v": 1}}, {"q": {"g": 2}, "u": {"$set": {"hit": 1}}}
    for ordered in False, True:
        for a, b, want in (({"locale": "en"}, None, [-1]), (None, {"locale": "en"}, [1])):
            s.delete_many({})
            s.insert_many([{"_id": -1, "k": -1, "v": "a", "g": 1}, {"_id": 1, "k": 1, "v": "B", "g": 1}])
            c.app.command("update", "s", updates=[{**x, **({"collation": y} if y else {})} for x, y in ((mine, a), (other, b))], ordered=ordered)
            if (got := [d["_id"] for d in s.find({"hit": 1})]) != want:
                bad.append(f"sorted by {a}, before a statement with {b}, ordered: {ordered}: changed {got}, not {want}")

    # an insert has no variables, whether a client sends it or the router makes one of an upsert
    ask, to = c.admin.command, [{"$set": {"n": "$$v"}}]
    for name in "s", "u":
        for ordered in False, True:
            c.app[name].delete_many({})
            ops = [{"insert": 0, "document": {"_id": 5, "k": 5}}, {"update": 0, "filter": {"_id": 5}, "updateMods": to}, {"update": 0, "filter": {"g": 6}, "updateMods": [{"$set": {"_id": 6, "k": -6, "n": "$$v"}}], "upsert": True},
                   {"insert": 0, "document": {"_id": 7, "k": -7}}, {"delete": 0, "filter": {"$expr": {"$eq": ["$_id", "$$v"]}}, "multi": True}]
            r = ask({"bulkWrite": 1, "ops": ops, "nsInfo": [{"ns": f"app.{name}"}], "let": {"v": 7}, "ordered": ordered})
            up = c.app.command("update", name, updates=[{"q": {"g": 8}, "u": [{"$set": {"_id": 8, "k": 8, "n": "$$v"}}], "upsert": True}], let={"v": 7})
            got = [(d["_id"], d.get("n")) for d in c.app[name].find().sort("_id", 1)]
            if r["nErrors"] or up.get("writeErrors") or got != [(5, 7), (6, 7), (8, 7)]:
                bad.append(f"variables of writes to {name}, ordered: {ordered}: {got}, {str(r['cursor']['firstBatch'])[:300]}, {up.get('writeErrors')}")

    # the part of a pipeline that runs at the router, and what it asks the shards in turn
    s.delete_many({})
    s.insert_many([{"_id": i, "k": i if i % 2 else -i - 1} for i in range(300)])
    two_shards(rs, c, "app.t")
    c.app.t.insert_many([{"_id": i, "k": -i} for i in range(5)])
    c.app.command({"create": "w", "viewOn": "s", "pipeline": [{"$sort": {"_id": 1}}]})
    by, three = {"$sort": {"_id": 1}}, {"$match": {"$expr": {"$eq": ["$_id", "$$w"]}}}
    for what, name, p, want in (
        ("$set", "s", [{"$limit": 200}, {"$set": {"x": "$$v"}}], [1] * 200),
        ("$set over a view", "w", [{"$limit": 200}, {"$set": {"x": "$$v"}}], [1] * 200),
        ("$match", "s", [by, {"$limit": 9}, {"$match": {"$expr": {"$lt": ["$_id", "$$w"]}}}, {"$set": {"x": "$_id"}}], [0, 1, 2]),
        ("$group", "s", [by, {"$group": {"_id": "$$w", "x": {"$push": {"$multiply": ["$$v", "$_id"]}}}}, {"$set": {"x": {"$size": "$x"}}}], [300]),
        ("$facet", "s", [{"$limit": 1}, {"$facet": {"a": [{"$set": {"x": "$$w"}}]}}, {"$set": {"x": {"$first": "$a.x"}}}], [3]),
        ("$lookup", "s", [by, {"$limit": 200}, {"$lookup": {"from": "t", "let": {"v": 5}, "pipeline": [three, {"$set": {"y": {"$add": ["$$v", "$$w"]}}}], "as": "a"}}, {"$set": {"x": {"$first": "$a.y"}}}], [8] * 200),
        ("$graphLookup", "s", [by, {"$limit": 200}, {"$graphLookup": {"from": "t", "startWith": "$$w", "connectFromField": "none", "connectToField": "_id", "as": "a"}}, {"$set": {"x": {"$first": "$a._id"}}}], [3] * 200),
        ("$unionWith", "s", [{"$limit": 1}, {"$set": {"x": 0}}, {"$unionWith": {"coll": "t", "pipeline": [three, {"$set": {"x": {"$add": ["$$v", "$_id"]}}}]}}], [0, 4]),
        ("a variable without a value", "s", [{"$limit": 1}, {"$set": {"x": {"$ifNull": ["$$none", "none"]}}}], ["none"]),
    ):
        try:
            got = [d.get("x") for d in c.app[name].aggregate(p, let={"v": 1, "w": {"$add": ["$$v", 2]}, "none": "$$REMOVE"}, batchSize=100)]
        except PyMongoError as e:
            got = str(e)[:200]
        if got != want:
            bad.append(f"variables in {what}: {str(got)[:300]}, not {str(want)[:100]}")
    return bad


@test("Sharding")
def a_router_goes_by_the_collections_own_collation(cx):
    """What a router compares, groups or looks for by itself follows the default collation of the collection or view, unless the command names one."""
    rs, bad = cx.sharded(), []
    c, second = (r.client() for r in rs.routers)
    db, en, simple = c.app, {"locale": "en", "strength": 2}, {"locale": "simple"}

    def make(name, docs=(), how=en, sharded=True):
        db.command({"create": name, **({"collation": how} if how else {})})
        if sharded:
            rs.admin({"shardCollection": f"app.{name}", "key": {"k": 1}, **({"collation": simple} if how else {})})
            rs.admin({"split": f"app.{name}", "middle": {"k": 0}})
            on = c.config.chunks.find_one({"uuid": c.config.collections.find_one({"_id": f"app.{name}"})["uuid"], "min": {"k": 0}})["shard"]
            rs.admin({"moveChunk": f"app.{name}", "find": {"k": 1}, "to": "shard1" if on == "shard0" else "shard0"})
        if docs:
            db[name].insert_many(docs)

    def same(what, got, want):
        if got != want:
            bad.append(f"{what}: {str(got)[:300]}, not {str(want)[:300]}")

    def attempt(f):
        try:
            return f()
        except PyMongoError as e:
            return f"error {e.code}: {str(e)[:150]}"

    words = [{"_id": i, "k": -i if i % 2 else i, "v": v, "n": i} for i, v in enumerate("B a D c b A d C".split(), 1)]
    more = [{"_id": i, "k": i if i % 2 else -i, "v": v, "to": to} for i, (v, to) in enumerate((("A", "B"), ("b", "c"), ("C", "D"), ("x", "a")), 1)]
    for name, docs in ("s", words), ("t", more):
        make(name, docs)
        make(name + "0", docs, None)
        make("u" + name, docs, sharded=False)
        make("u" + name + "0", docs, None, sharded=False)
    for name, on, how in ("w", "s0", en), ("w0", "s", None), ("uw", "us0", en), ("uw0", "us", None):
        db.command({"create": name, "viewOn": on, "pipeline": [{"$match": {"n": {"$gt": 0}}}], **({"collation": how} if how else {})})

    # what one server says of all of it is what a router has to say of its parts
    by, low, tidy = {"$sort": {"v": 1, "_id": 1}}, {"$toLower": "$v"}, {"$sort": {"_id": 1}}
    push = {"$push": "$_id"}
    pipelines = {
        "$sort": lambda t: [by],
        "$sort and $limit": lambda t: [by, {"$limit": 3}, {"$project": {"v": 1}}],
        "$match after a $limit": lambda t: [by, {"$limit": 8}, {"$match": {"v": {"$in": ["a", "C"]}}}],
        "$match by $expr": lambda t: [tidy, {"$limit": 8}, {"$match": {"$expr": {"$lt": ["$v", "C"]}}}],
        "$group": lambda t: [{"$group": {"_id": "$v", "n": {"$sum": "$n"}}}, {"$sort": {"n": 1}}, {"$project": {"_id": 0}}],
        "$group with $push": lambda t: [by, {"$group": {"_id": "$v", "n": push}}, {"$sort": {"n": 1}}, {"$project": {"_id": 0}}],
        "$min and $max": lambda t: [{"$group": {"_id": None, "a": {"$min": "$v"}, "z": {"$max": "$v"}}}, {"$set": {"a": {"$toLower": "$a"}, "z": {"$toLower": "$z"}}}],
        "$addToSet": lambda t: [{"$group": {"_id": None, "a": {"$addToSet": "$v"}}}, {"$project": {"n": {"$size": "$a"}}}],
        "$sortByCount": lambda t: [{"$match": {"n": {"$ne": 8}}}, {"$sortByCount": "$v"}, {"$match": {"count": 1}}, {"$project": {"_id": 0}}],
        "$bucket": lambda t: [{"$bucket": {"groupBy": "$v", "boundaries": ["a", "c", "e"], "default": "other", "output": {"n": {"$sum": 1}}}}],
        "$setWindowFields": lambda t: [{"$setWindowFields": {"partitionBy": "$v", "sortBy": {"n": 1}, "output": {"r": {"$sum": "$n", "window": {"documents": ["unbounded", "current"]}}}}}, tidy],
        "$setWindowFields by text": lambda t: [{"$match": {"n": {"$lt": 5}}}, {"$setWindowFields": {"sortBy": {"v": 1}, "output": {"r": {"$rank": {}}}}}, tidy],
        "$lookup": lambda t: [by, {"$lookup": {"from": t, "localField": "v", "foreignField": "v", "as": "j"}}],
        "$lookup with a pipeline": lambda t: [by, {"$lookup": {"from": t, "let": {"v": "$v"}, "pipeline": [{"$match": {"$expr": {"$eq": ["$v", "$$v"]}}}, by], "as": "j"}}],
        "$graphLookup": lambda t: [by, {"$graphLookup": {"from": t, "startWith": "$v", "connectFromField": "to", "connectToField": "v", "depthField": "d", "as": "j"}}, {"$unwind": "$j"}, {"$sort": {"n": 1, "j._id": 1}}],
        "$unionWith": lambda t: [{"$unionWith": {"coll": t, "pipeline": [{"$match": {"v": "a"}}]}}, {"$sort": {"v": 1, "_id": 1, "k": 1}}],
        "$facet": lambda t: [{"$facet": {"a": [by, {"$match": {"v": "b"}}]}}],
    }
    asks = {
        "find": lambda n, o: list(db[n].find({}, **o).sort([("v", 1), ("_id", 1)])),
        "find, batch by batch": lambda n, o: list(db[n].find({}, batch_size=2, **o).sort([("v", 1), ("_id", 1)])),
        "find with a filter": lambda n, o: list(db[n].find({"v": {"$gte": "b", "$lt": "D"}}, **o).sort([("v", -1), ("_id", 1)]).skip(1).limit(3)),
        "distinct": lambda n, o: sorted(x.lower() for x in db[n].distinct("v", **o)),
        "count": lambda n, o: db[n].count_documents({"v": {"$in": ["a", "D"]}}, **o),
        "count, the command": lambda n, o: db.command({"count": n, "query": {"v": {"$in": ["a", "D"]}}, **o})["n"],
        **{k: lambda n, o, p=p: list(db[n].aggregate(p("u" * (n[0] == "u") + "t" + "0" * (n[-1] == "0")), batchSize=3, **o)) for k, p in pipelines.items()},
    }
    first = [d["v"] for d in db.s.find({"_id": {"$in": [1, 2, 3, 4]}}).sort("v")]
    same("a sorted find", first, ["a", "B", "c", "D"])
    for what, ask in asks.items():
        for name in "s", "s0", "w", "w0":
            for o in ({}, {"collation": simple}, {"collation": en}) if name[0] == "s" else ({},):
                same(f"{what} of {name} with {o}", attempt(lambda: ask(name, o)), attempt(lambda: ask("u" + name, o)))
    # the collection it starts from is on one shard, the other on both, and the other way round
    for what in "$lookup", "$lookup with a pipeline", "$graphLookup", "$unionWith":
        for a, b, one in (("us", "t", "ut"), ("us", "t0", "ut"), ("us0", "t", "ut0"), ("s", "ut", "ut"), ("s", "ut0", "ut"), ("s0", "ut", "ut0"), ("uw", "t0", "ut")):
            alone = "us" if one == "ut" else "us0"
            same(f"{what} from {a} into {b}", attempt(lambda: list(db[a].aggregate(pipelines[what](b), batchSize=3))), attempt(lambda: list(db[alone].aggregate(pipelines[what](one)))))
    same("another collation for a view", attempt(lambda: list(db.w.find({}, collation=simple)))[:9], "error 167")
    same("a stage at the router behind $merge's source", attempt(lambda: list(db.us.aggregate([by, {"$limit": 3}, {"$match": {"v": "A"}}, {"$merge": "m"}]))), [])
    same("what that wrote", sorted(d["_id"] for d in db.m.find()), [2, 6])

    # writes that pick one document
    pick = lambda name, o: {
        "update": lambda: (db.command({"update": name, "updates": [{"q": {"k": {"$ne": 99}}, "u": {"$set": {"hit": 1}}, "sort": {"v": 1}, **o}]}), db[name].find_one({"hit": 1})["_id"])[1],
        "findAndModify": lambda: db.command({"findAndModify": name, "query": {}, "sort": {"v": -1}, "update": {"$set": {"hit": 2}}, **o})["value"]["_id"],
        "findAndModify, remove": lambda: db.command({"findAndModify": name, "query": {}, "sort": {"v": 1}, "remove": True, **o})["value"]["_id"],
        "bulkWrite": lambda: (c.admin.command({"bulkWrite": 1, "ops": [{"update": 0, "filter": {}, "updateMods": {"$set": {"hit": 3}}, "sort": {"v": 1}, **o}], "nsInfo": [{"ns": f"app.{name}"}]}), db[name].find_one({"hit": 3})["_id"])[1],
        "delete of many": lambda: db.command({"delete": name, "deletes": [{"q": {"v": "C"}, "limit": 0, **o}]})["n"],
        "delete of one": lambda: db.command({"delete": name, "deletes": [{"q": {"v": "b"}, "limit": 1, **o}]})["n"],
    }
    four = [{"_id": v, "k": k, "v": v} for v, k in (("B", -1), ("a", 1), ("D", 2), ("c", -2))]
    make("p"), make("p0", how=None)
    for name, o, plain in ("p", {}, False), ("p", {"collation": simple}, True), ("p0", {}, True), ("p0", {"collation": en}, False):
        for what, want in {"update": "Ba", "findAndModify": "cD", "findAndModify, remove": "Ba", "bulkWrite": "Ba", "delete of many": [0, 1], "delete of one": [0, 1]}.items():
            db[name].delete_many({})
            db[name].insert_many(four)
            same(f"{what} of {name} with {o}", attempt(pick(name, o)[what]), want[0 if plain else 1])

    # texts in the shard key: a chunk ends between two that the collation takes for one
    db.command({"create": "g", "collation": en})
    rs.admin({"shardCollection": "app.g", "key": {"k": 1}, "collation": simple})
    rs.admin({"split": "app.g", "middle": {"k": "a"}})
    on = c.config.chunks.find_one({"uuid": c.config.collections.find_one({"_id": "app.g"})["uuid"], "min": {"k": "a"}})["shard"]
    rs.admin({"moveChunk": "app.g", "find": {"k": "a"}, "to": "shard1" if on == "shard0" else "shard0"})

    def texts():
        db.g.delete_many({})
        db.g.insert_many([{"_id": i, "k": k, "n": 0} for i, k in enumerate(("A", "a", "B", "b"))])

    texts()
    ids = lambda q, **o: sorted(d["_id"] for d in db.g.find(q, **o))
    same("find by a shard key that is text", ids({"k": "a"}), [0, 1])
    same("find in a range of it", ids({"k": {"$gte": "a", "$lt": "B"}}), [0, 1])
    same("the same by simple comparison", ids({"k": "a"}, collation=simple), [1])
    same("aggregate by it", sorted(d["_id"] for d in db.g.aggregate([{"$match": {"k": {"$in": ["a", "x"]}}}])), [0, 1])
    same("count by it", db.command({"count": "g", "query": {"k": "B"}})["n"], 2)
    same("distinct by it", len(db.g.distinct("_id", {"k": "B"})), 2)
    same("update of many by it", db.g.update_many({"k": "a"}, {"$set": {"n": 1}}).modified_count, 2)
    same("delete by it", db.g.delete_many({"k": "B"}).deleted_count, 2)
    same("findAndModify by it", db.command({"findAndModify": "g", "query": {"k": "A"}, "sort": {"_id": -1}, "update": {"$set": {"n": 2}}})["value"]["_id"], 1)
    same("an upsert that finds one", db.g.update_one({"k": "a", "_id": 0}, {"$set": {"n": 3}}, upsert=True).matched_count, 1)
    same("an upsert of many by it", attempt(lambda: db.g.update_many({"k": "z"}, {"$set": {"n": 3}}, upsert=True))[:8], "error 61")
    texts()
    same("an update of one that is there", [db.g.replace_one({"_id": 0, "k": "a"}, {"k": "A", "n": 5}).matched_count, ids({"n": 5})], [1, [0]])

    # two _ids that the collation takes for one, on two shards or on one: the document found is the one changed
    make("i", [{"_id": "x", "k": 1, "v": 2}, {"_id": "X", "k": -1, "v": 1}])
    db.command({"update": "i", "updates": [{"q": {"v": {"$gt": 0}}, "u": {"$set": {"hit": 1}}, "sort": {"v": -1}}]})
    same("an update of one of two such _ids", [d["_id"] for d in db.i.find({"hit": 1})], ["x"])
    make("j", [{"_id": "x", "k": 1, "v": 2}, {"_id": "X", "k": 1, "v": 1}, {"_id": "y", "k": -1, "v": 3}], None)
    db.command({"update": "j", "updates": [{"q": {"_id": "x"}, "u": {"$set": {"hit": 1}}, "sort": {"v": 1}, "collation": en}]})
    same("the same on one shard", [d["_id"] for d in db.j.find({"hit": 1})], ["X"])
    same("an upsert whose _id the collation takes for another one's", attempt(lambda: db.command({"findAndModify": "i", "query": {"v": 9}, "update": {"$setOnInsert": {"_id": "X", "k": 2}}, "upsert": True}))[:11], "error 11000")

    # another collection of that name, made through the other router
    for how, sharded, want in ((None, True, "BDac"), (en, True, "aBcD"), (None, False, "BDac"), (en, False, "aBcD"), (simple, True, "BDac")):
        second.app.drop_collection("p")
        second.app.command({"create": "p", **({"collation": how} if how else {})})
        if sharded:
            second.admin.command({"shardCollection": "app.p", "key": {"k": 1}, "collation": simple})
            second.admin.command({"split": "app.p", "middle": {"k": 0}})
            second.admin.command({"moveChunk": "app.p", "find": {"k": 1}, "to": "shard1"})
        second.app.p.insert_many(four)
        for r, x in enumerate((c, second)):
            same(f"router {r}, made again with {how}, sharded: {sharded}, find", "".join(d["v"] for d in x.app.p.find().sort("v")), want)
            same(f"router {r}, made again with {how}, sharded: {sharded}, aggregate", "".join(d["v"] for d in x.app.p.aggregate([{"$unionWith": "none"}, {"$sort": {"v": 1}}])), want)
    second.app.command({"create": "z", "viewOn": "s0", "collation": en})
    same("a view", [d["_id"] for d in db.z.find().sort([("v", 1), ("_id", 1)])], [2, 6, 1, 5, 4, 8, 3, 7])
    second.app.drop_collection("z")
    second.app.command({"create": "z", "viewOn": "s0"})
    same("the view made again without one", [d["_id"] for d in db.z.find().sort([("v", 1), ("_id", 1)])], [6, 1, 8, 3, 2, 5, 4, 7])

    # what $merge writes: "A" is another one than "a", unless the pipeline goes by a collation that takes them for one
    make("e", [{"_id": "x", "k": 1, "v": "a"}])
    for on, keys in ("e", [("k", 1), ("v", 1)]), ("f", [("v", 1)]):
        db[on].create_index(keys, unique=True, name="by_v", collation=simple if on == "e" else en)
    db.f.insert_one({"_id": 1, "v": "a"})
    into = lambda name, to, **o: attempt(lambda: list(db[name].aggregate([{"$match": {"v": "A", "k": {"$gt": 1}}}, {"$set": {"_id": "$n", "k": 1}}, {"$merge": {"into": to, **o}}])))
    same("$merge without a collation, by an index without one", [into("s0", "e", on=["k", "v"]), sorted(d["v"] for d in db.e.find())], [[], ["A", "a"]])
    same("$merge without a collation into a collection with one", str(into("s0", "e"))[:14], "error 11749300")
    same("$merge by the collection's collation", [into("us", "f", on="v", whenMatched=[{"$set": {"hit": 1}}]), list(db.f.find())], [[], [{"_id": 1, "v": "a", "hit": 1}]])

    # a change stream shows the document that changed, not one that the collation takes for it
    db.g.delete_many({})
    db.g.insert_many([{"_id": "x", "k": "a"}, {"_id": "X", "k": "A"}])
    with db.g.watch(full_document="updateLookup", max_await_time_ms=500) as w:
        for d in list(db.g.find()):
            db.g.update_one({"_id": d["_id"], "k": d["k"]}, {"$set": {"by": d["_id"]}}, collation=simple)
        same("what a change stream shows", sorted((e["documentKey"]["_id"], e["fullDocument"]["_id"]) for e in (next(w), next(w))), [("X", "X"), ("x", "x")])

    # another shard key, another name
    rs.admin({"reshardCollection": "app.s", "key": {"n": 1}, "numInitialChunks": 1})
    rs.admin({"split": "app.s", "middle": {"n": 5}})
    on = c.config.chunks.find_one({"uuid": c.config.collections.find_one({"_id": "app.s"})["uuid"], "min": {"n": 5}})["shard"]
    rs.admin({"moveChunk": "app.s", "find": {"n": 5}, "to": "shard1" if on == "shard0" else "shard0", "_waitForDelete": True})
    same("after another shard key", [d["_id"] for d in db.s.find().sort([("v", 1), ("_id", 1)])], [2, 6, 1, 5, 4, 8, 3, 7])
    rs.admin({"renameCollection": "app.s", "to": "app.r"})
    same("after another name", [d["_id"] for d in db.r.find().sort([("v", 1), ("_id", 1)])], [2, 6, 1, 5, 4, 8, 3, 7])
    if not os.path.isdir(cx.binary):
        # earlier versions kept what shardCollection was told, which had to be "simple"
        rs.sets[2].primary().client().config.collections.update_one({"_id": "app.r"}, {"$set": {"defaultCollation": simple}})
        second.admin.command("flushRouterConfig")
        same("as earlier versions kept it", [d["_id"] for d in second.app.r.find().sort([("v", 1), ("_id", 1)])], [2, 6, 1, 5, 4, 8, 3, 7])
    return bad


@test("Sharding")
def views_of_both_shards_in_a_transaction(cx):
    """A view of a sharded collection, or one that joins it, is read in a transaction: as the first statement, after others, before writes. The transaction goes on."""
    rs, bad = cx.sharded(), []
    c = rs.routers[0].client()
    two_shards(rs, c, "app.s")
    db, everything = c.app, list(range(-3, 4))
    db.s.insert_many([{"_id": i, "k": i, "a": abs(i)} for i in everything])
    db.u.insert_many([{"_id": i, "a": i} for i in range(4)])
    join = {"$lookup": {"from": "s", "localField": "a", "foreignField": "a", "as": "j"}}
    for name, on, p in ("v", "s", [{"$match": {"a": {"$gte": 0}}}]), ("vv", "v", [{"$set": {"b": 1}}]), ("w", "u", [join]):
        db.command({"create": name, "viewOn": on, "pipeline": p})
    ids = lambda docs: sorted(d["_id"] for d in docs)
    reads = {
        "find": lambda s, v: ids(db[v].find({}, session=s, batch_size=2)),
        "find with a sort": lambda s, v: [d["_id"] for d in db[v].find({}, session=s).sort("_id", 1)],
        "count": lambda s, v: list(range(db[v].count_documents({}, session=s))),
        "distinct": lambda s, v: sorted(db[v].distinct("_id", session=s)),
        "aggregate": lambda s, v: ids(db[v].aggregate([{"$match": {"a": {"$lt": 9}}}], session=s, batchSize=2)),
        "a $lookup into the view": lambda s, v: sorted({x["_id"] for d in db.u.aggregate([{**join, "$lookup": {**join["$lookup"], "from": v}}], session=s) for x in d["j"]}),
    }

    def check(what, got, want):
        if got != want:
            bad.append(f"{what}: {got}, not {want}")

    for (what, read), v, first, level in ((r, v, f, l) for r in reads.items() for v in ("v", "vv", "w") for f in ("nothing", "a read", "a write") for l in ("local", "snapshot")):
        if v == "w" and "view" in what:
            continue
        here = f"{what} of {v} after {first}, {level}"
        shown = lambda more=(): list(range(4)) + [9] * bool(more) if v == "w" else list(range(7 + len(more))) if what == "count" else sorted([*everything, *more])
        try:
            with c.start_session() as s:
                s.start_transaction(read_concern=ReadConcern(level))
                if first == "a read":
                    db.s.find_one({"k": 1}, session=s)
                elif first == "a write":
                    db.s.insert_one({"_id": 9, "k": 9, "a": 2}, session=s)
                more = [9] * (first == "a write" and v != "w")
                check(here, read(s, v), shown(more))
                db.s.insert_one({"_id": -9, "k": -9, "a": 2}, session=s)
                check(f"{here}, after its own write", read(s, v), shown([*more, -9] if v != "w" else more))
                if db.s.count_documents({}) != 7:
                    bad.append(f"{here}: others see what is not committed")
                s.commit_transaction()
            check(f"{here}, committed", ids(db.s.find()), sorted([*everything, -9, *[9] * (first == "a write")]))
        except PyMongoError as e:
            bad.append(f"{here}: {str(e)[:200]}")
        db.s.delete_many({"_id": {"$in": [9, -9]}})

    # given up, or ended by a mistake, such a transaction leaves nothing behind
    for how in "given up", "a mistake":
        with c.start_session() as s:
            s.start_transaction()
            db.v.find_one({}, session=s)
            db.s.update_many({}, {"$set": {"hit": 1}}, session=s)
            try:
                if how == "a mistake":
                    list(db.v.aggregate([{"$set": {"x": {"$divide": [1, "$a"]}}}], session=s))
                    bad.append("a division by zero in a transaction went well")
                s.abort_transaction()
            except PyMongoError as e:
                check(how, how, "a mistake")
        check(f"{how}: changed", db.s.count_documents({"hit": 1}), 0)
        db.s.update_many({}, {"$inc": {"n": 1}})
    db.v.drop()
    db.command({"collMod": "s", "validator": {}})  # waits for all that still read it
    left = [n for r in rs.sets[:2] if (n := r.primary().client().admin.command("serverStatus")["transactions"]["currentOpen"])]
    check("transactions left open at the shards", left, [])
    return bad


@test("Sharding")
def reads_go_to_members_with_the_tags_asked_for(cx):
    """$readPreference's tag sets: the first one that a member fits decides, also for later batches, $lookup and change streams."""
    from pymongo.read_preferences import Nearest, PrimaryPreferred, Secondary, SecondaryPreferred

    other = {"votes": 0, "priority": 0}
    rs, bad = cx.sharded(members=3, extra=[{}, {**other, "tags": {"use": "web"}}, {**other, "tags": {"use": "report"}}]), []
    rs.spread("app.c", "app.o")
    c = rs.client(w=3)
    c.app.c.insert_many([{"_id": i} for i in range(40)])
    c.app.o.insert_many([{"_id": i} for i in range(40)])
    rs.wait_healthy()
    on = [[s.client().app for s in r.servers] for r in rs.sets[:2]]  # no other member than the first can be primary
    for d in (d for m in on for d in m):
        d.command("profile", 2)
    web, report, no = {"use": "web"}, {"use": "report"}, {"use": "nothing"}
    cases = [(Secondary([report]), {2}), (Secondary([no, web]), {1}), (Secondary([web, report]), {1}), (SecondaryPreferred([report]), {2}), (SecondaryPreferred([no]), {0}),
             (PrimaryPreferred([no]), {0}), (Nearest([report]), {2}), (Nearest([no, {}]), {0, 1, 2}), (Secondary([{}]), {1, 2})]
    for n, (pref, want) in enumerate(cases):
        what, k = f"{pref.mongos_mode} {pref.tag_sets}", c.app.get_collection("c", read_preference=pref)
        try:
            for _ in range(8):
                if len(list(k.find({}, batch_size=7, comment=f"r{n}"))) != 40:
                    bad.append(f"{what}: documents are missing")
            list(k.aggregate([{"$lookup": {"from": "o", "localField": "_id", "foreignField": "_id", "as": "j"}}], batchSize=7, comment=f"r{n}"))
            with k.watch(comment=f"r{n}", max_await_time_ms=100) as w:
                w.try_next()
        except PyMongoError as e:
            bad.append(f"{what}: {str(e)[:200]}")
        got = [{i for i, d in enumerate(m) if d.system.profile.find_one({"command.comment": f"r{n}", "ns": {"$ne": "app.system.profile"}})} for m in on]
        if got != [want, want]:
            bad.append(f"{what}: members {got} of the shards were read, not {want}")
    for pref, code in (({"mode": "secondary", "tags": [no]}, 133), ({"mode": "primary", "tags": [report]}, 2)):
        try:
            c.app.command({"find": "c", "filter": {"_id": 1}, "$readPreference": pref})  # one shard: one wait for a member
            bad.append(f"{pref} succeeded")
        except PyMongoError as e:
            if e.code != code:
                bad.append(f"{pref}: {str(e)[:200]}")
    return bad


@test("Sharding")
def reads_go_around_members_that_do_not_answer(cx):
    """Secondaries of a shard freeze or are killed: reads through routers go on elsewhere, and only the first may wait for them."""
    rs, bad, real = cx.sharded(members=3, extra=[{}, *[{"votes": 0, "priority": 0}] * 2]), [], os.path.isdir(cx.binary)
    rs.spread("app.near")
    c = rs.client(w="majority")
    c.app.near.insert_many([{"_id": i} for i in range(100)])
    rs.wait_healthy()
    first, others = rs.sets[0].primary(), rs.sets[0].secondaries()
    modes = ["primaryPreferred", "secondaryPreferred", "nearest", "secondary"]

    def reads(what, router, mode, seconds, limits):
        """limits: for the slowest read, and for the slowest after the first of them that took long."""
        took, end = [], time.time() + seconds
        try:
            with router.client(readPreference=mode, socketTimeoutMS=30000, retryReads=False) as k:
                while time.time() < end:
                    t = time.time()
                    n = len(list(k.app.near.find({})))
                    took.append(time.time() - t)
                    if n != 100:
                        bad.append(f"{what}, {mode}: {n} documents of 100")
                        return
                    time.sleep(0.01)
        except PyMongoError as e:
            bad.append(f"{what}, {mode}: after {len(took)} reads {str(e)[:200]}")
            return
        took = sorted(took + [0])  # there may be a single one
        cx.note.append(f"{what}, {mode}: {len(took)} reads, median {took[len(took) // 2] * 1000:.1f} ms, slowest {took[-1] * 1000:.0f} and {took[-2] * 1000:.0f} ms")
        if not real and (took[-1] > limits[0] or took[-2] > limits[1]):
            bad.append(cx.note[-1])

    def everybody(what, router, seconds, limits, modes=modes):
        ts = [threading.Thread(target=reads, args=(f"{what}, {router.name}", router, m, seconds, limits)) for m in modes]
        [t.start() for t in ts]
        [t.join() for t in ts]

    a, b = rs.routers
    for how, down, up in (("frozen", lambda s: s.pause(), lambda s: s.resume()), ("killed", lambda s: s.kill(), lambda s: s.start())):
        everybody("all well", a, 1, (1, 1))
        down(others[0])
        everybody(f"one {how}", a, 9, (0.6, 0.6))  # long enough for it to be asked again
        b.kill()
        b.start()  # it knows nobody yet, nor who is primary
        everybody(f"one {how}", b, 2, (2.7, 0.6))
        down(others[1])
        everybody(f"both {how}", a, 9, (2.7, 0.6), modes[:3])
        t = time.time()
        try:
            with a.client(readPreference="secondary", retryReads=False) as k:
                list(k.app.near.find({}, max_time_ms=1000))
            bad.append(f"both {how}: a secondary was read from")
        except PyMongoError as e:
            if time.time() - t > 5:
                bad.append(f"both {how}: it took {time.time() - t:.1f} s to say {e}")
        [up(s) for s in others]
        rs.wait_healthy()
        # they are read from again before long, each of them
        count = lambda: [s.client().admin.command("serverStatus")["opcounters"]["query"] for s in others]
        time.sleep(1)
        before, end = count(), time.time() + 20
        with a.client(readPreference="secondary") as k:
            while min(n - m for m, n in zip(before, count())) < 5 and time.time() < end:
                list(k.app.near.find({}))
                time.sleep(0.02)
        if time.time() >= end:
            bad.append(f"after {how}: {before} reads, then {count()}")
    if rs.sets[0].primary() is not first:
        return bad + ["the shard got another primary"]
    first.kill()  # nobody else may be elected
    others[0].pause()
    everybody("no primary, one frozen", a, 9, (2.7, 0.6))
    rs.heal()
    return bad


@test("Sharding")
def graph_lookups_that_ask_the_same_again(cx):
    """Many documents of a $graphLookup at a router start from the same links, or come to them. The shards are asked once for each list of links and batch, and every document reaches what it would reach alone, in the same order."""
    from bson import Regex
    rs, bad, real = cx.sharded(), [], os.path.isdir(cx.binary)
    c = rs.client()
    app = c.app
    rs.spread("app.c")
    for n in ("app.g", "app.big"):  # whoever has one of the links up to 9 is on one shard, the others on the other
        rs.admin({"shardCollection": n, "key": {"k": 1}})
        rs.admin({"split": n, "middle": {"k": 10}})
        rs.admin({"moveChunk": n, "find": {"k": 10}, "to": "shard1" if c.config.chunks.find_one({"uuid": c.config.collections.find_one({"_id": n})["uuid"], "min": {"k": 10}})["shard"] == "shard0" else "shard0"})
    kinds = [1, 1.0, Int64(1), Decimal128("1"), "a", "A", None, [], [1], [2, 1], [1, 2], [None], [None, 1], ["A", 3], {"a": 1}, {"a": 1.0}, True, *(["c", "d"] if real else [Regex("a"), [[1]]])]  # (what MongoDB finds for the last two depends on what it has looked for before)
    app.c.insert_many([{"_id": i, "five": i % 5, "own": i, "leaf": 10 + i % 5, **({"any": kinds[i % 20]} if i % 20 < 19 else {})} for i in range(60)])
    # 0..9 lead to their double and one more, and the leaves lead back to where all began
    app.g.insert_many([{"_id": i, "k": i, "up": [2 * i, 2 * i + 1] if i < 10 else 0, "n": 0, "t": "bA"[i % 2], "any": kinds[i % 20] if i % 20 < 19 else 9, "p": i % 3} for i in range(80)])
    app.g.insert_many([{"_id": f"none {i}", "k": 100 + i} for i in range(3)] + [{"_id": "null", "k": 104, "any": None}])
    app.big.insert_many([{"_id": i, "k": i, "x": "x" * 300000} for i in range(6)])
    count = lambda: sum(s.primary().client().admin.command("serverStatus")["metrics"]["commands"]["aggregate"]["total"] for s in rs.sets[:2])
    graph = lambda start, to="k", of="g", out="up", **more: {"$graphLookup": {"from": of, "startWith": "$" + start, "connectFromField": out, "connectToField": to, "as": "j", **more}}
    first = {"$sort": {"_id": 1}}

    def ask(what, *stages, least, most, same=True, **o):
        """Asks for all, which should take so many commands beside the two for the documents, and for each document alone."""
        before = count()
        got = list(app.c.aggregate([first, *stages], **o))
        asked = count() - before - 2
        if not real and not least <= asked <= most:
            bad.append(f"{what}: {asked} commands at the shards, not {least} to {most}")
        cx.note.append(f"{what}: {asked}")
        if same:
            want = [d for i in range(60) for d in app.c.aggregate([{"$match": {"_id": i}}, *stages], **o)]
            if real:  # it promises no order
                [d[k].sort(key=repr) for d in got + want for k in "ji" if k in d]
            if got != want:
                bad.append(f"{what}: {[(a, b) for a, b in zip(got, want) if a != b][:1]}, {len(got)} and {len(want)}"[:900])
        return got

    ask("five starts", graph("five", out="none"), least=5, most=5)
    ask("one level of the leaves", graph("leaf", maxDepth=0), least=5, most=5)
    ask("depth", graph("five", depthField="d"), least=20, most=25)
    ask("depth, two levels", graph("five", maxDepth=1, depthField="d.e"), least=9, most=12)
    ask("a filter", graph("five", restrictSearchWithMatch={"p": {"$ne": 1}}, depthField="d"), least=9, most=12)
    ask("nothing shared", graph("own", out="none"), least=60, most=60)
    ask("kinds of links", graph("any", to="any", out="none"), least=17, most=38)
    ask("kinds of links, on", graph("any", to="any", out="any", depthField="d"), least=17, most=120)
    ask("a collation", graph("any", to="t", out="none"), least=17, most=38, collation={"locale": "en", "strength": 2})
    ask("two at once", graph("five", out="none"), {"$graphLookup": {**graph("five", out="none", to="p")["$graphLookup"], "as": "i"}}, least=15, most=15)
    ask("more than 1 MB", graph("five", of="big", out="none"), least=6, most=60)

    # a view that may show something else each time is asked each time
    r = {"$set": {"r": {"$rand": {}}}}
    app.command("create", "shown", viewOn="g", pipeline=[r])
    app.command("create", "over", viewOn="shown", pipeline=[{"$set": {"y": 1}}])
    app.command("create", "still", viewOn="g", pipeline=[{"$set": {"y": 1}}])
    ask("a view", graph("five", of="still", out="none"), least=5, most=20)
    for of in ("shown", "over"):
        got = ask(f"a view with $rand, {of}", graph("five", of=of, out="none"), least=60, most=1000, same=False)
        if not real and len({d["j"][0]["r"] for d in got}) != len(got):
            bad.append(f"{of}: the same comes twice")

    # a batch may keep what it has found, the next one looks again
    c.close()
    c = rs.client(retryWrites=False)
    app = c.app
    app.many.insert_many([{"_id": i, "five": 5, "leaf": 10} for i in range(1000)])
    for what, start in ("the first level", "leaf"), ("the second level", "five"):
        app.g.update_one({"k": 10}, {"$set": {"n": 1}})
        cur = app.many.aggregate([first, graph(start, depthField="d")], batchSize=2)
        n = lambda d: next(x["n"] for x in d["j"] if x["_id"] == 10)
        seen = [n(next(cur))]
        app.g.update_one({"k": 10}, {"$set": {"n": 2}})
        seen += [n(d) for d in cur]
        if not real and (seen[0] != 1 or seen[-1] != 2 or seen != sorted(seen)):  # a shard of MongoDB has looked for them all by then
            bad.append(f"{what}, in batches: {collections.Counter(seen)}")
    return bad


@test("Sharding")
def repeats_whose_search_goes_wrong(cx):
    """A write for one document that does not name the shard key is repeated. Meanwhile the search for it would fail, or find another document. It is done once, and the answers that follow belong to their questions."""
    rs, bad, real = cx.sharded(), [], os.path.isdir(cx.binary)
    c = rs.client()
    rs.admin({"shardCollection": "app.o", "key": {"k": 1}})
    rs.admin({"split": "app.o", "middle": {"k": 0}})
    rs.admin({"moveChunk": "app.o", "find": {"k": 1}, "to": "shard1" if c.config.chunks.find_one({"min": {"k": 0}})["shard"] == "shard0" else "shard0"})
    done = {"$set": {"g": "done"}, "$inc": {"n": 1}}
    cmds = {
        "update": lambda q: {"update": "o", "updates": [{"q": q, "u": done}]},
        "two updates": lambda q: {"update": "o", "updates": [{"q": q, "u": done}, {"q": q, "u": done}]},
        "upsert": lambda q: {"update": "o", "updates": [{"q": {**q, "new": True}, "u": {"$set": {"z": 1}, "$inc": {"n": 1}}, "upsert": True}]},
        "delete": lambda q: {"delete": "o", "deletes": [{"q": q, "limit": 1}]},
        "modify, new": lambda q: {"findAndModify": "o", "query": q, "sort": {"k": 1}, "update": done, "new": True},
        "modify, old": lambda q: {"findAndModify": "o", "query": q, "sort": {"k": -1}, "update": done},
        "modify, remove": lambda q: {"findAndModify": "o", "query": q, "remove": True},
    }
    if real:  # it repeats an upsert as an update, and answers a repeat with the error of its search
        del cmds["upsert"]
    parts = ("ok", "code", "n", "nModified", "value", "writeErrors", "upserted")
    see = lambda: list(c.app.o.find().sort("_id"))
    for turn in range(int(cx.seconds)):
        c.app.o.delete_many({})
        c.app.o.insert_many([{"_id": f"{g} {k}", "g": g, "k": k, "n": 0, "z": 1} for g in cmds for k in (-3, -2, -1, 1, 2, 3)])
        fresh = lambda k: {**cmds[k]({"g": k, **({} if real else {"$expr": {"$gt": [{"$divide": [1, "$z"]}, 0]}})}), "lsid": {"id": Binary(uuid.uuid4().bytes, 4)}, "txnNumber": Int64(1)}
        all_ = {k: fresh(k) for k in cmds}
        ask = lambda i, k: (lambda r: {p: r.get(p) for p in parts})(rs.routers[i].raw(all_[k], "app"))
        first = {k: ask(0, k) for k in cmds}
        bad += [f"{k}: {r}" for k, r in first.items() if r["ok"] != 1 or r["writeErrors"] or not (r["n"] or r["value"])]
        fails = turn % 2 == 0 and not real
        if fails:
            c.app.o.update_many({}, {"$set": {"z": 0}})
            r = rs.routers[0].raw(fresh("update"), "app")
            if r["ok"] and not r.get("writeErrors"):
                bad.append(f"the search was to fail: {r}"[:400])
        want = see()
        for i in (0, 1, 0):
            for k in cx.R.sample(list(cmds), len(cmds)):
                if (r := ask(i, k)) != first[k]:
                    bad.append(f"{k}, repeated when the search {'fails' if fails else 'finds another'}: first {first[k]}, then {r}"[:400])
                n, x = cx.R.randrange(10**9), cx.R.choice(want)
                got = rs.routers[i].raw({"aggregate": "o", "pipeline": [{"$match": {"_id": x["_id"]}}, {"$set": {"x": n}}], "cursor": {}}, "app")
                if got.get("cursor", {}).get("firstBatch") != [{**x, "x": n}]:
                    bad.append(f"after '{k}' repeated, the answer to another question is {got}"[:400])
        if (got := see()) != want:
            bad.append(f"the repeats changed {[b for b in got if b not in want][:4]}, gone {[b for b in want if b not in got][:4]}"[:600])
        if len(bad) > 4:
            break
    return bad


@test("Sharding")
def lookups_that_ask_the_same_again(cx):
    """Many documents of a $lookup at a router have the same key. The shards are asked once for each key and batch, and every document finds what it would find alone."""
    rs, bad, real = cx.sharded(), [], os.path.isdir(cx.binary)
    c = rs.client()
    app = c.app
    rs.spread("app.c", "app.many")
    rs.admin({"shardCollection": "app.o", "key": {"k": 1}})
    rs.admin({"split": "app.o", "middle": {"k": 3}})
    rs.admin({"moveChunk": "app.o", "find": {"k": 3}, "to": "shard1" if c.config.chunks.find_one({"min": {"k": 3}})["shard"] == "shard0" else "shard0"})
    kinds = [1, 1.0, Int64(1), Decimal128("1"), Decimal128("1.0"), "1", True, None, [], [1], [1, 2], [2, 1], [[1]], {"a": 1}, {"a": 1.0}, {"b": 1}]
    app.c.insert_many([{"_id": i, "k": i % 5, "two": i % 2, **({"any": kinds[i % 17]} if i % 17 < 16 else {})} for i in range(68)])
    app.many.insert_many([{"_id": i, "k": 0} for i in range(1000)])
    app.o.insert_many([{"_id": i, "k": i % 5, "n": 0} for i in range(15)])
    app.big.insert_many([{"_id": i, "k": min(i, 5), "x": "x" * 300000} for i in range(9)])
    app.u.insert_many([{"_id": i, "k": i} for i in range(5)])
    count = lambda: sum(s.primary().client().admin.command("serverStatus")["metrics"]["commands"]["aggregate"]["total"] for s in rs.sets[:2])
    look = lambda of="o", field="k", **more: {"$lookup": {"from": of, "localField": field, "foreignField": "k", "as": "j", **more}}
    first = {"$sort": {"_id": 1}}

    def ask(what, *stages, least, most, same=True):
        """Asks for all, which should take so many questions beside the two for the documents, and for each document alone."""
        before = count()
        got = list(app.c.aggregate([first, *stages]))
        asked = count() - before - 2
        if not real and not least <= asked <= most:
            bad.append(f"{what}: {asked} questions, not {least} to {most}")
        cx.note.append(f"{what}: {asked}")
        if same and got != (want := [d for i in range(68) for d in app.c.aggregate([{"$match": {"_id": i}}, *stages])]):
            bad.append(f"{what}: {[(a, b) for a, b in zip(got, want) if a != b][:2]}, {len(got)} and {len(want)}"[:600])
        return got

    typed = {"let": {"v": "$any"}, "pipeline": [first, {"$limit": 1}, {"$project": {"t": {"$type": "$$v"}, "v": "$$v"}}]}
    unwind = {"$unwind": "$j"}
    ask("five keys", look(pipeline=[first]), least=5, most=5)
    ask("five keys, unwound", look(pipeline=[first]), unwind, least=5, most=5)
    ask("no more wanted after the first", look(pipeline=[first]), unwind, {"$limit": 1}, least=1, most=1, same=False)
    ask("kinds of keys", look(field="any", pipeline=[first]), least=15, most=30)  # 1 and [1] ask for the same, and so do null, [] and nothing
    ask("kinds of variables", {"$lookup": {"from": "o", "as": "j", **typed}}, least=17, most=34)
    ask("two variables", look(let={"a": "$two", "b": "$_id"}, pipeline=[first, {"$project": {"s": {"$add": ["$n", "$$a"]}}}]), least=68, most=68)
    ask("a variable and a key", look(let={"a": "$two"}, pipeline=[first, {"$project": {"s": {"$add": ["$n", "$$a"]}}}]), least=10, most=10)
    ask("a pipeline inside", look(let={"a": "$two"}, pipeline=[first, look("u", let={"b": "$n"}, pipeline=[{"$set": {"s": ["$$a", "$$b"]}}])]), least=20, most=60)
    ask("more than 1 MB", look("big", pipeline=[first]), least=6, most=68)
    app.c.update_many({"_id": {"$gte": 60}}, {"$set": {"k": 5}})
    ask("one answer of more than 1 MB", look("big", pipeline=[first]), unwind, least=13, most=68)

    # what may be something else each time is asked for each time
    r = {"$set": {"r": {"$rand": {}}}}
    js = {"lang": "js", "args": []}
    app.command("create", "shown", viewOn="o", pipeline=[r])
    app.command("create", "here", viewOn="u", pipeline=[r])  # one shard has all of it, and only that shard knows what it shows
    app.command("create", "over", viewOn="u", pipeline=[look("here", pipeline=[]), {"$set": {"r": "$j.r"}}])
    for what, of, p in (("$rand", "o", [r]), ("a view", "shown", []), ("a view on one shard", "here", []), ("a view of a view", "over", []), ("a view inside", "o", [look("here"), {"$set": {"r": "$j.r"}}]),
                        ("$function", "o", [{"$set": {"r": {"$function": {"body": Code("function() { return Math.random() }"), **js}}}}])):
        got = ask(what, {"$match": {"_id": {"$lt": 60}}}, look(of, pipeline=p), unwind, least=60, most=1000, same=False)
        if len({str(d["j"]["r"]) for d in got}) != len(got):
            bad.append(f"{what}: the same comes twice")
    group = {"$group": {"_id": None, "a": {"$accumulator": {"init": Code("function() { return 0 }"), "accumulate": Code("function(s) { return s + 1 }"), "accumulateArgs": [], "merge": Code("function(a, b) { return a + b }"), "lang": "js"}}}}
    for what, p in (("$sample", [{"$sample": {"size": 1}}]), ("$sampleRate", [{"$match": {"$sampleRate": 0.5}}]), ("$accumulator", [group]), ("$collStats", [{"$collStats": {"count": {}}}])):
        ask(what, {"$lookup": {"from": "o", "pipeline": p, "as": "j"}}, least=68, most=1000, same=False)

    # a batch may keep what it has found, the next one looks again
    c.close()
    c = rs.client(retryWrites=False)
    app, write = c.app, lambda n: c.app.o.update_one({"k": 0, "_id": 0}, {"$set": {"n": n}})
    for how, more, n in (("whole", [], lambda d: d["j"][0]["n"]), ("unwound", [unwind], lambda d: d["j"]["n"])):
        p = [first, look(pipeline=[{"$match": {"_id": 0}}]), *more]
        once = lambda s: {n(d) for d in app.many.aggregate(p, batchSize=2000, session=s)}
        write(1)
        cur = app.many.aggregate(p, batchSize=2)
        seen = [n(next(cur))]
        write(2)
        seen += [n(d) for d in cur]
        if not real and (seen[0] != 1 or seen[-1] != 2 or seen != sorted(seen)):  # a shard of MongoDB has looked for them all by then
            bad.append(f"{how}, in batches: {collections.Counter(seen)}")
        for kind, o in (("snapshot", {"snapshot": True}), ("transaction", {})):
            write(2)
            with c.start_session(**o) as s:
                if not o:
                    s.start_transaction(ReadConcern("snapshot"))
                seen = [once(s)]
                write(3)
                seen.append(once(s))
                if not o:
                    app.o.insert_one({"_id": 100, "k": 0, "n": 4}, session=s)
                    seen.append({n(d) for d in app.many.aggregate([first, look(pipeline=[{"$match": {"_id": 100}}]), *more], batchSize=2000, session=s)})
                    s.abort_transaction()
            if seen != [{2}, {2}, {4}][:len(seen)]:
                bad.append(f"{how}, in a {kind}: {seen}")
    return bad


@test("Sharding")
def limits_behind_other_stages_reach_the_shards(cx):
    """A $limit behind a $sort and stages that give one document for each one they get: no shard returns more than $skip and $limit take."""
    rs, bad = cx.sharded(), []
    rs.spread("app.l")
    c = rs.client()
    k = lambda i: i * 7919 % 1000  # all of 0..999, each once
    c.app.l.insert_many([{"_id": i, "k": k(i), "t": [1, 2] if k(i) % 3 == 0 else []} for i in range(1000)])
    c.app.names.insert_many([{"_id": i} for i in range(1000)])
    on = [s.primary().client().app for s in rs.sets[:2]]

    def ask(what, stages, want, most=None):
        for d in on:
            d.command("profile", 0)
            d.system.profile.drop()
            d.command("profile", 2)
        try:
            got = [d["k"] for d in c.app.l.aggregate([{"$sort": {"k": 1}}, *stages])]
        except PyMongoError as e:
            got = str(e)[:200]
        sent = [sum(x.get("nreturned", 0) for x in d.system.profile.find({"ns": "app.l"})) for d in on]
        if got != want:
            bad.append(f"{what}: {str(got)[:200]}, expected {want}"[:400])
        if most and not all(0 < n <= most for n in sent):
            bad.append(f"{what}: the shards returned {sent} documents, {most} from each would do")

    one_each = {"$project": {"k": 1}}, {"$set": {"x": 1}}, {"$unset": "t"}, {"$replaceRoot": {"newRoot": {"k": "$k"}}}, {"$lookup": {"from": "names", "localField": "_id", "foreignField": "_id", "as": "j"}}
    for s in one_each:
        name = next(iter(s))
        ask(name, [s, {"$limit": 10}], list(range(10)), 10)
        ask(f"{name} and $skip", [s, {"$skip": 5}, {"$limit": 10}], list(range(5, 15)), 15)
    # an $unwind makes more documents of one, or none: the limit stays behind it
    joined = {"$lookup": {"from": "names", "localField": "t", "foreignField": "_id", "as": "j"}}
    ask("$lookup and $unwind", [joined, {"$unwind": "$j"}, {"$limit": 9}], [0, 0, 3, 3, 6, 6, 9, 9, 12])
    ask("$set of the sorted field", [{"$set": {"k": {"$subtract": [0, "$k"]}}}, {"$limit": 10}], [-i for i in range(10)], 10)
    most = {"$skip": Int64(2**63 - 1)}
    ask("the largest $skip twice", [{"$project": {"k": 1}}, most, most, {"$limit": 10}], [])
    ask("an error beyond the limit", [{"$set": {"x": {"$divide": [1, {"$subtract": ["$k", 20]}]}}}, {"$limit": 10}], list(range(10)), 10)
    return bad


@test("Sharding")
def shards_send_only_the_fields_that_a_group_reads(cx):
    """A $group that only the router can do, a $facet or a $bucketAuto gets the fields it reads and no others, and answers what it does with whole documents."""
    import bson
    from bson.raw_bson import RawBSONDocument

    rs, bad = cx.sharded(), []
    c = rs.client()
    two_shards(rs, c, "app.g")
    at = c.app.g
    docs = [{"_id": i, "k": i if i % 2 else -i - 1, "g": i % 5, **({"b": i % 7} if i % 3 else {}), "a": {"x": [i % 4, {"y": i % 3}]}, "t": "word " * (i % 6 + 1), "pad": "x" * 2000} for i in range(600)]
    at.insert_many(docs)
    c.app.u.insert_many(docs)
    for name in "g", "u":
        c.app[name].create_index([("b", 1), ("_id", 1)])
        c.app[name].create_index([("t", "text")])
    c.app.command({"create": "v", "viewOn": "g", "pipeline": [{"$match": {"g": {"$gt": 1}}}, {"$set": {"w": {"$add": ["$g", 1]}}}]})
    on = [s.primary().client().app for s in rs.sets[:2]]

    def sent(stages):
        for d in on:
            d.command("profile", 0)
            d.system.profile.drop()
            d.command("profile", 2)
        list(at.aggregate(stages))
        n = [sum(x.get("responseLength", 0) for x in d.system.profile.find({"ns": "app.g"})) for d in on]
        for d in on:
            d.command("profile", 0)
        return n

    by = lambda *k: {"$sort": {**{f: 1 for f in k}, "_id": 1}}
    group = lambda key="$g", **f: {"$group": {"_id": key, **f}}
    first = {"$first": "$a.x"}
    for what, stages in (("$first", [by("k"), group(f=first)]), ("$push", [by("k"), group(f={"$push": "$b"})]), ("$addToSet", [group(f={"$addToSet": "$b"})])):
        n = sent(stages)
        if not all(0 < x < 100000 for x in n):
            bad.append(f"{what}: the shards sent {n} bytes, whole documents have 600000 each")

    # with $$ROOT the shards send whole documents
    score = {"$sort": {"s": {"$meta": "textScore"}, "_id": 1}}
    for where, stages in (("g", [by("k"), group(f=first, l={"$last": "$b"})]), ("g", [by("b"), group(None, f={"$push": "$b"})]), ("g", [by("k"), group(None, f={"$push": 5})]),
                          ("g", [by("a.x.1.y", "b"), group(f={"$push": "$_id"})]), ("g", [by("a.x.0"), group("$a.x.y", f=first)]), ("g", [by("b"), {"$limit": 50}, group(f={"$push": "$b"})]),
                          ("g", [{"$match": {"$text": {"$search": "word"}}}, score, group(f={"$push": "$_id"})]), ("g", [{"$match": {"$text": {"$search": "word"}}}, by("k"), group(f={"$push": {"$meta": "textScore"}})]),
                          ("g", [{"$set": {"b": {"$add": ["$b", "$$v"]}}}, by("k"), group(f={"$push": "$b"})]), ("g", [{"$project": {"g": 1, "k": 1}}, by("k"), group(f={"$push": "$b"}, h={"$first": "$k"})]),
                          ("v", [by("k"), group("$w", f={"$push": "$b"})])):
        got, want = [], []
        for out, last in (got, {}), (want, {"all": {"$last": "$$ROOT"}}):
            try:
                out += [{k: v for k, v in d.items() if k != "all"} for d in c.app[where].aggregate([*stages[:-1], {"$group": {**stages[-1]["$group"], **last}}, {"$sort": {"_id": 1}}], let={"v": 3})]
            except PyMongoError as e:
                out.append(str(e)[:200])
        if got != want or not got or isinstance(got[0], str):
            bad.append(f"{where}, {stages}: {str(got)[:200]}, with whole documents {str(want)[:200]}")

    # an index alone could answer here, and does not know which fields are missing
    want = [i % 7 for i in sorted(range(600), key=lambda i: (i % 3 > 0, i % 7 if i % 3 else 0, i)) if i % 3]
    for name in "g", "u":
        c.app[name].aggregate([by("b"), group(None, f={"$push": "$b"}), {"$out": "o"}])
        if (got := c.app.o.find_one()["f"]) != want:
            bad.append(f"$group and $out of {name}: {str(got)[:100]}, expected {str(want)[:100]}")

    # a field that is there twice hides no other
    two = b"".join(bson.encode({k: v})[4:-1] for k, v in (("_id", 1000), ("k", 1), ("a", 1), ("a", 2), ("g", 7)))
    at.insert_one(RawBSONDocument((len(two) + 5).to_bytes(4, "little") + two + b"\0"))
    me, a_g = {"_id": 1000}, {"a": 1, "g": 1}
    for what, got in (("find", at.find(me, a_g)), ("$project", at.aggregate([{"$match": me}, {"$project": a_g}])), ("$group", at.aggregate([{"$match": me}, group(g={"$first": "$g"}, a={"$push": "$a"})]))):
        if (found := [d.get("g") for d in got]) != [7]:
            bad.append(f"{what} of a document that has a field twice: g is {found}")

    # $facet and $bucketAuto answer as they do for a collection that is not sharded, to the order of the fields
    c.app.u.insert_one(RawBSONDocument((len(two) + 5).to_bytes(4, "little") + two + b"\0"))
    push, count = {"$push": "$b"}, [{"$count": "n"}]
    facet = lambda **f: {"$facet": f}
    auto = {"$bucketAuto": {"groupBy": "$g", "buckets": 3, "output": {"f": push, "a": {"$push": "$a"}}}}
    stored = [{"$match": {"g": {"$lt": 4}}}, {"$project": {"b": 1, "a.x": 1}}]
    index = {"$unwind": {"path": "$a.x", "includeArrayIndex": "b"}}
    added = {"$addFields": {"g": {"$add": ["$g", 1]}, "b": "$k"}}
    shown = facet(p=[{"$project": {"k": 1, "g": 1, "b": 1, "t": 1}}], s=[{"$sortByCount": "$g"}])
    for narrow, stages in ((True, [by("k"), facet(n=count, f=[group(f=push), {"$sort": {"_id": 1}}], p=stored)]), (True, [by("k"), auto]),
                           (False, [by("k"), facet(e=[], n=count)]), (False, [by("k"), facet(r=[group(f={"$push": "$$ROOT"})], n=count)]),
                           (False, [index, by("k"), shown]), (False, [added, by("k"), shown]), (True, [index, by("k"), facet(f=[group(f=push)])]),
                           (None, [{"$match": me}, facet(p=[{"$project": a_g}], f=[group(a={"$push": "$a"})])]), (None, [{"$match": me}, auto])):
        got, want = ([bson.encode(d) for d in c.app[name].aggregate(stages)] for name in ("g", "u"))
        if got != want:
            bad.append(f"{stages}: {str([bson.decode(d) for d in got])[:200]}, unsharded {str([bson.decode(d) for d in want])[:200]}")
        n = [] if narrow is None else sent(stages)
        if not all(0 < x < 100000 if narrow else x > 500000 for x in n):
            bad.append(f"{stages}: the shards sent {n} bytes, whole documents have 600000 each")
    return bad


@test("Sharding")
def shards_send_only_the_fields_that_a_sorted_page_needs(cx):
    """A sorted page with an inclusion projection gets no more from the shards than it needs, and answers as an unsharded collection does."""
    import bson
    from bson.codec_options import CodecOptions
    from bson.raw_bson import RawBSONDocument

    rs, bad = cx.sharded(), []
    c = rs.client()
    two_shards(rs, c, "app.p")
    some_a = lambda i: ({"a": [{"x": i, "z": 1}, 2]}, {"a": []}, {"a": i}, {"a": {"x": 1, "0": 2, "y": i}}, {})[i % 5]
    some_b = lambda i: ({"b": None}, {}, {"b": i % 7})[i % 3]
    docs = [{"_id": i, **some_b(i), **some_a(i), "u": i * 37 % 400, "k": i if i % 2 else -i - 1, "arr": [i % 4, i % 9], "d": {"x": i % 11, "y": 1}, "s": "Ab"[i % 2] + "x", "pad": "x" * 2000} for i in range(400)]
    pairs = (("_id", 1000), ("u", 7), ("a", 1), ("k", 1), ("a", 2), ("b", 3), ("u", 8), ("arr", []), ("pad", ""))
    two = b"".join(bson.encode({k: v})[4:-1] for k, v in pairs)
    for name in "p", "n":
        c.app[name].insert_many(docs)
        c.app[name].insert_one(RawBSONDocument((len(two) + 5).to_bytes(4, "little") + two + b"\0"))
    for name, of in ("v", "p"), ("w", "n"):
        c.app.command({"create": name, "viewOn": of, "pipeline": [{"$match": {"u": {"$gte": 0}}}]})
    on = [s.primary().client().app for s in rs.sets[:2]]
    raw = CodecOptions(document_class=RawBSONDocument)

    def find(name, projection, sort=None, skip=0, limit=0, filter=None, **o):
        return [d.raw for d in c.app.get_collection(name, codec_options=raw).find(filter or {}, projection, sort=list((sort or {"u": 1, "_id": 1}).items()), skip=skip, limit=limit, **o)]

    def agg(name, projection, sort=None, before=(), page=(), **o):
        return [d.raw for d in c.app.get_collection(name, codec_options=raw).aggregate([*before, {"$sort": sort or {"u": 1, "_id": 1}}, *page, {"$project": projection}], **o)]

    def same(what, ask, name="p", *a, **o):
        got, want = ask(name, *a, **o), ask({"p": "n", "v": "w"}[name], *a, **o)
        if got != want or not got:
            i = next((i for i, (x, y) in enumerate(zip(got, want)) if x != y), 0)
            bad.append(f"{what}: {len(got)} documents, {str([bson.decode(d) for d in got[i:i+1]])[:200]}, unsharded {len(want)}, {str([bson.decode(d) for d in want[i:i+1]])[:200]}")

    def sent(ask):
        for d in on:
            d.command("profile", 0)
            d.system.profile.drop()
            d.command("profile", 2)
        ask()
        n = [sum(x.get("responseLength", 0) for x in d.system.profile.find({"ns": "app.p"})) for d in on]
        for d in on:
            d.command("profile", 0)
        return n

    few, page = {"u": 1, "d.x": 1}, [{"$skip": 10}, {"$limit": 100}]
    narrow = {"find": lambda: find("p", few, skip=10, limit=100), "find without a limit": lambda: find("p", few), "find of a view": lambda: find("v", few, skip=10, limit=100),
              "$project": lambda: agg("p", few, page=page), "$project without a limit": lambda: agg("p", few), "$project of a view": lambda: agg("v", few, page=page)}
    for what, ask in narrow.items():
        n = sent(ask)
        if not all(0 < x < 50000 for x in n):
            bad.append(f"{what}: the shards sent {n} bytes")
    meta = {"u": 1, "m": {"$meta": "sortKey"}}
    for what, projection in ("exclusion", {"d": 0}), ("$slice", {"arr": {"$slice": 1}, "u": 1}), ("$elemMatch", {"arr": {"$elemMatch": {"$gt": 1}}, "u": 1}), ("$$ROOT", {"r": "$$ROOT"}), ("$meta", meta):
        asks = [lambda: find("p", projection)] + ([lambda: agg("p", projection)] if what in ("exclusion", "$$ROOT", "$meta") else [])
        for ask in asks:
            n = sent(ask)
            if not all(x > 300000 for x in n):
                bad.append(f"{what}: the shards sent {n} bytes, not whole documents")

    for projection in {"a.x": "$u"}, {"a.0": "lit"}, {"a": {"q": "$b"}}:
        for ask in find, agg:
            same(f"{ask.__name__} {projection}", ask, "p", projection)
    for projection, sort in (({"s": 1}, {"d.x": 1, "_id": -1}), ({"s": 1, "_id": 0}, {"arr": -1, "_id": 1}), ({"d.y": 1, "a.x": 1}, {"a": 1, "u": 1, "_id": 1}),
                             ({"arr": 1, "u": 1, "a": 1, "b": 1}, None), ({"x": "$a", "y": "$u", "_id": 0}, {"b": 1, "_id": 1})):
        for ask in find, agg:
            same(f"{ask.__name__} {projection} by {sort}", ask, "p", projection, sort)
        same(f"a view, {projection} by {sort}", find, "v", projection, sort, skip=5, limit=50)
    for stage, after in (({"$set": {"a": "$u", "new": 1}}, lambda d: {**d, "a": d["u"], "new": 1}), ({"$unset": "b"}, lambda d: {k: v for k, v in d.items() if k != "b"}),
                         ({"$replaceRoot": {"newRoot": {"u": "$u", "_id": "$_id", "b": "$b", "a": "$a"}}}, lambda d: {k: d[k] for k in ("u", "_id", "b", "a") if k in d})):
        keep = {"a": 1, "b": 1, "new": 1, "u": 1}
        got = [list(bson.decode(d).items()) for d in agg("p", keep, before=[{"$match": {"_id": {"$lt": 1000}}}, stage])]
        want = [[(k, v) for k, v in after(d).items() if k == "_id" or k in keep] for d in sorted(docs, key=lambda d: d["u"])]
        if got != want:
            bad.append(f"{stage} before $sort: {str([(x, y) for x, y in zip(got, want) if x != y][:2])[:300]}")
    for what, o in ("collation", {"collation": {"locale": "en", "strength": 2}}), ("transaction", {}), ("snapshot", {}):
        with c.start_session(snapshot=what == "snapshot") as session:
            if what == "transaction":
                session.start_transaction()
            same(what, find, "p", {"s": 1, "a.x": 1}, {"s": 1, "_id": -1}, skip=3, limit=150, session=session, **o)
            if what == "transaction":
                session.abort_transaction()

    # an index covers all of this, and does not know which fields are missing
    c.app.p.create_index([("k", 1), ("b", 1), ("_id", 1)], name="kb")
    mine = sorted(docs, key=lambda d: d["k"])
    for projection, name in ({"b": 1, "k": 1}, "b"), ({"x": "$b", "k": 1}, "x"):
        kept = lambda d: {name: d["b"]} if "b" in d else {}
        want = [{"_id": d["_id"], **(kept(d) if name == "b" else {}), "k": d["k"], **(kept(d) if name == "x" else {})} for d in mine]
        got = [bson.decode(d) for d in find("p", projection, {"k": 1}, filter={"k": {"$gte": -1000}, "_id": {"$lt": 1000}}, hint="kb")]
        if [list(d.items()) for d in got] != [list(d.items()) for d in want]:
            bad.append(f"{projection} with a covering index: {str([x for x, y in zip(got, want) if x != y][:3])[:300]}")
    return bad


@test("Sharding")
def a_positional_projection_over_several_shards(cx):
    """The router, which projects what it has merged, finds the item that the filter met, as an unsharded collection does."""
    import bson.int64

    rs, bad = cx.sharded(), []
    c = rs.client()
    ci = {"locale": "en", "strength": 2}
    for name in "p", "cp":
        o = {"collation": ci} if name == "cp" else {}
        c.app.create_collection(name, **o)
        c.app[name].create_index("k", collation={"locale": "simple"})
        rs.admin({"shardCollection": f"app.{name}", "key": {"k": 1}, **({"collation": {"locale": "simple"}} if o else {})})
        rs.admin({"split": f"app.{name}", "middle": {"k": 0}})
        on = c.config.chunks.find_one({"min": {"k": 0}, "uuid": c.config.collections.find_one({"_id": f"app.{name}"})["uuid"]})["shard"]
        rs.admin({"moveChunk": f"app.{name}", "find": {"k": 1}, "to": "shard1" if on == "shard0" else "shard0", "_waitForDelete": True})
    c.app.create_collection("cn", collation=ci)
    doc = lambda i: {"_id": i, "k": i if i % 2 else -i - 1, "u": i * 37 % 60, "arr": [i % 4, 9, i % 3], "e": [{"x": i % 3, "y": 0}, {"x": 2, "y": i % 5}, {"x": i % 4, "y": 7}],
                     "d": {"l": [1, i % 5, 3]}, "w": ["a", "BC"[i % 2], "c"], "t": "word " * (i % 3 + 1), "at": [i, 0]}
    for name in "p", "n", "cp", "cn":
        c.app[name].insert_many([doc(i) for i in range(60)])
        c.app[name].create_index([("t", "text")], collation={"locale": "simple"})
        c.app[name].create_index([("at", "2d")], collation={"locale": "simple"})

    def got(ask):
        try:
            return ask()
        except PyMongoError as e:
            return f"error {getattr(e, 'code', e)}"

    def same(what, ask, names=("p", "n"), fails=False):
        a, b = (got(lambda: ask(c.app[n])) for n in names)
        if a != b or isinstance(a, str) != fails or not a:
            bad.append(f"{what}: {str(a)[:200]}, unsharded {str(b)[:200]}")

    by = [("u", 1), ("_id", 1)]
    find = lambda f, p, sort=by, **o: lambda at: list(at.find(f, p, sort=sort, **o))
    arr = {"arr.$": 1}
    for what, f, p in (("an item", {"arr": 2}, arr), ("$in", {"arr": {"$in": [1, 2]}}, arr), ("$or", {"$or": [{"arr": 1}, {"arr": 2}]}, arr), ("$and", {"arr": {"$gt": 1}, "u": {"$gte": 0}}, arr),
                       ("$elemMatch", {"e": {"$elemMatch": {"x": 2, "y": {"$gt": 1}}}}, {"e.$": 1}), ("a dotted path", {"e.y": {"$gt": 2}}, {"e.$": 1, "u": 1}), ("an array below", {"d.l": {"$gt": 1}}, {"d.l.$": 1})):
        same(what, find(f, p))
        same(f"{what}, in batches", find(f, p, skip=2, limit=30, batch_size=4))
    same("an array as the sort", find({"arr": 2}, arr, [("arr", -1), ("_id", 1)]))
    same("$text", find({"$text": {"$search": "word"}, "arr": 2}, arr))
    same("by the text score", lambda at: list(at.find({"$text": {"$search": "word"}, "arr": 2}, {"arr.$": 1, "s": {"$meta": "textScore"}}, sort=[("s", {"$meta": "textScore"}), ("_id", 1)])))
    same("by distance", lambda at: list(at.find({"at": {"$near": [0, 0]}, "arr": 2}, arr)))
    same("the command's collation", find({"w": "b"}, {"w.$": 1}, batch_size=4, collation=ci))
    same("the collection's collation", find({"w": "b"}, {"w.$": 1}, batch_size=4), ("cp", "cn"))
    same("a simple collation", find({"w": "B"}, {"w.$": 1}, collation={"locale": "simple"}), ("cp", "cn"))
    for what, f, p, o in (("no array in the filter", {"u": {"$gte": 0}}, arr, {}), ("$expr", {"arr": 2, "$expr": {"$eq": ["$_id", "$_id"]}}, arr, {}),
                          ("let", {"arr": 2, "$expr": {"$gte": ["$u", "$$v"]}}, arr, {"let": {"v": 0}}), ("two of them", {"arr": 2}, {"arr.$": 1, "w.$": 1}, {})):
        same(what, find(f, p, **o), fails=True)

    one = lambda f, **o: lambda at: at.find_one_and_update(f, {"$inc": {"n": 1}}, projection=arr, sort=by, **o)
    same("findAndModify", one({"arr": 2}))
    same("findAndModify with a collation", one({"w": "b", "arr": 1}, collation=ci))
    same("findAndModify by the collection's collation", one({"w": "b", "arr": 2}), ("cp", "cn"))
    same("findAndModify that removes", lambda at: at.find_one_and_delete({"arr": 0}, projection=arr, sort=by))
    # the document moves to the other shard
    move = lambda i, **o: lambda at: at.find_one_and_update({"_id": i, "k": doc(i)["k"], "arr": 9}, {"$set": {"k": -doc(i)["k"]}}, projection=arr, **o)
    same("findAndModify that changes the shard key", move(5))

    def within(at):
        with c.start_session() as s, s.start_transaction():
            return move(7, session=s)(at)

    same("the same in a transaction", within)
    # and a repeat of one that did so is answered from the document it moved
    with c.start_session() as s:
        cmd = {"findAndModify": "p", "query": {"_id": 9, "k": 9, "arr": 9}, "update": {"$set": {"k": -9}}, "fields": arr, "txnNumber": bson.int64.Int64(1000)}
        for turn in "first", "repeated":
            if (value := got(lambda: c.app.command(dict(cmd), session=s)["value"])) != {"_id": 9, "arr": [9]}:
                bad.append(f"findAndModify with a new shard key, {turn}: {str(value)[:200]}")
    return bad


def two_shards(rs, c, name):
    """A collection with key k: what is below 0 on one shard, the rest on the other."""
    rs.admin({"shardCollection": name, "key": {"k": 1}})
    rs.admin({"split": name, "middle": {"k": 0}})
    on = c.config.chunks.find_one({"min": {"k": 0}})["shard"]
    rs.admin({"moveChunk": name, "find": {"k": 1}, "to": "shard1" if on == "shard0" else "shard0", "_waitForDelete": True})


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
    if not os.path.isdir(cx.binary) and took > 8:
        bad.append(f"the router worked {took:.1f} s for an ordered insert of {n} documents")
    return bad


@test("Sharding")
def an_ordered_insert_in_a_transaction_goes_at_once(cx):
    """In a transaction the shards get all documents of an ordered insert together. The answer names the first that failed, as if they had gone one by one."""
    rs, bad = cx.sharded(), []
    c = rs.client()
    two_shards(rs, c, "app.t")
    side = lambda i: i if i % 2 else -i - 1  # one shard and the other by turns
    c.app.t.insert_many([{"_id": f"old{i}", "k": side(i)} for i in range(2)])
    asked = lambda: sum(r.primary().client().admin.command("serverStatus")["opcounters"]["insert"] for r in rs.sets[:2])
    commands = lambda: sum(r.primary().client().admin.command("serverStatus")["metrics"]["commands"]["insert"]["total"] for r in rs.sets[:2])

    def insert(docs):
        with c.start_session() as s:
            s.start_transaction()
            try:
                c.app.t.insert_many(docs, session=s)
                s.commit_transaction()
                return None
            except BulkWriteError as e:
                if s.in_transaction:
                    s.abort_transaction()
                return e.details["nInserted"], [(w["index"], w["code"]) for w in e.details["writeErrors"]]

    before, docs = (asked(), commands()), [{"_id": i, "k": side(i)} for i in range(1000)]
    if (r := insert(docs)) or c.app.t.count_documents({}) != 1002:
        bad.append(f"1000 documents: {r}, {c.app.t.count_documents({})} are there and not 1002")
    sent = commands() - before[1]
    if asked() - before[0] != 1000 or not os.path.isdir(cx.binary) and sent > 8:
        bad.append(f"1000 documents took {sent} commands and {asked() - before[0]} inserts")
    for n, wrong in enumerate(([7], [6], [6, 7], [7, 6], [0, 1], [1], [99, 40, 41], [98])):
        docs = [{"_id": f"{n}-{i}", "k": side(i)} for i in range(100)]
        for i in wrong:
            docs[i] = {"_id": f"old{i % 2}", "k": side(i % 2)}
        if (r := insert(docs)) != (min(wrong), [(min(wrong), 11000)]):
            bad.append(f"duplicates at {wrong}: {r}")
    if (n := c.app.t.count_documents({})) != 1002:
        bad.append(f"{n} documents after transactions that failed, and not 1002")
    return bad


@test("Sharding")
def batches_while_pieces_move(cx):
    """Ordered and unordered inserts and updates of many documents, while the piece that half of them go to moves to and fro. Each is done once."""
    rs, bad, stop, batches = cx.sharded(), [], threading.Event(), []
    c = rs.client(w="majority")
    two_shards(rs, c, "app.m")
    c.app.m.create_index("b")

    def write():
        R = random.Random(cx.seed)
        try:
            while not stop.is_set() and not bad:
                b, ordered = len(batches), R.random() < 0.7
                docs = [{"_id": b * 1000 + i, "k": R.randrange(-50, 50), "b": b, "v": 0} for i in range(200)]
                c.app.m.insert_many(docs, ordered=ordered)
                r = c.app.m.bulk_write([UpdateOne({"_id": d["_id"], "k": d["k"]}, {"$inc": {"v": 1}}) for d in docs], ordered=ordered)
                got = list(c.app.m.find({"b": b}))
                if r.matched_count != 200 or sorted(got, key=lambda d: d["_id"]) != [{**d, "v": 1} for d in docs]:
                    bad.append(f"batch {b}, ordered {ordered}: {r.matched_count} matched, {len(got)} there, {sum(d['v'] for d in got)} updates")
                batches.append(b)
        except PyMongoError as e:
            bad.append(f"batch {len(batches)}: {e!r}"[:400])

    writer, moves, end = threading.Thread(target=write, daemon=True), 0, time.time() + cx.seconds
    writer.start()
    while time.time() < end and not bad:
        on = c.config.chunks.find_one({"min": {"k": 0}})["shard"]
        try:
            rs.admin({"moveChunk": "app.m", "find": {"k": 1}, "to": "shard1" if on == "shard0" else "shard0"})
            moves += 1
        except PyMongoError as e:
            if getattr(e, "code", None) not in RACES:
                raise
        time.sleep(cx.R.uniform(0, 0.3))
    stop.set()
    writer.join(60)
    cx.note.append(f"{len(batches)} batches, {moves} moves")
    if writer.is_alive():
        bad.append("a client still waits after a minute")
    return bad + ([] if batches and moves else [f"too little happened: {len(batches)} batches, {moves} moves"])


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
