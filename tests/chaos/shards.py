"""Sharded collections without transactions: pieces move and split, and servers die, while clients write and read."""
import collections, random, threading, time, uuid
from bson import Binary, Int64
from pymongo import ReturnDocument, UpdateOne
from pymongo.errors import PyMongoError
import load
from tests import chunk_of, other, test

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
        kind, k = "read", {}   # for the report, if the pieces cannot even be read
        try:
            all_ = list(c.config.chunks.find({"uuid": c.config.collections.find_one({"_id": name})["uuid"]}).sort("min", 1))
            k = R.choice(all_)
            kind = "split" if len(all_) < 5 else R.choice(["move", "move", "move", "split", "join"] if len(all_) < 14 else ["move", "join"])
            if kind == "move":
                c.admin.command({"moveChunk": name, "bounds": [k["min"], k["max"]], "to": other(k["shard"])})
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
                self.bad.append(f"{kind} of a piece of {name}, {k.get('min')} to {k.get('max')}: {e!r}"[:300])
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
                rs.admin({"moveChunk": "app.sum", "find": {"k": 1}, "to": other(on)})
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
            rs.admin({"moveChunk": "app.r", "find": {"k": 1}, "to": other(on), "_waitForDelete": True})
        for k, cmd in cmds.items():
            r = rs.routers[1].raw(cmd, "app")
            if (r := {p: r.get(p) for p in parts}) != first[k]:
                bad.append(f"{k}, repeated after {turn + 1} moves: first {first[k]}, then {r}"[:400])
        got = list(c.app.r.find({"k": {"$gte": at}}).sort("k"))
        if got != want:
            bad.append(f"after {turn + 1} moves the repeats changed {[b for b in got if b not in want][:4]}, gone {[a['_id'] for a in want if a['_id'] not in {b['_id'] for b in got}]}")
    return bad


def two_shards(rs, c, name):
    """A collection with key k: what is below 0 on one shard, the rest on the other."""
    rs.admin({"shardCollection": name, "key": {"k": 1}})
    rs.admin({"split": name, "middle": {"k": 0}})
    on = chunk_of(c, name, {"k": 0})["shard"]   # by the collection: every collection sharded by k has such a piece
    rs.admin({"moveChunk": name, "find": {"k": 1}, "to": other(on), "_waitForDelete": True})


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
            rs.admin({"moveChunk": "app.m", "find": {"k": 1}, "to": other(on)})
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
