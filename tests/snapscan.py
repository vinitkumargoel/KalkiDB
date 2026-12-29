#!/usr/bin/env python3
"""Reads in transactions and at older moments, compared with a simple model: a copy of the collection from when the snapshot was
taken, with the transaction's own changes made to it. Meanwhile other clients insert, change and remove documents, now and then
all of them. Half of the collections are capped, so that their oldest documents go. Every other round has indexes of all kinds, some
made after the snapshot was taken: they must find what a scan of the same snapshot finds.

Usage: snapscan.py <port of a replica set's primary> [seconds] [seed]
"""
import random
import sys
import time

from bson import Decimal128, Int64
from pymongo import MongoClient
from pymongo.errors import OperationFailure

port = int(sys.argv[1])
seconds = float(sys.argv[2]) if len(sys.argv) > 2 else 20
seed = int(sys.argv[3]) if len(sys.argv) > 3 else random.randrange(1 << 30)
R = random.Random(seed)
client = MongoClient("127.0.0.1", port, directConnection=True, retryWrites=False)
db = client.snapscan
checks = 0


def same(what, got, want):
    global checks
    checks += 1
    if got != want:
        lost, more = [d for d in want if d not in got], [d for d in got if d not in want]
        sys.exit(f"seed {seed}: {what}: {len(got)} documents in place of {len(want)}; missing {lost[:5]}, not expected {more[:5]}" + ("" if lost or more else ", in another order"))


class World:
    """One collection as it is now, in the order of insertion for a capped one."""
    def __init__(self, n):
        self.capped = R.random() < .5
        self.most = R.choice([20, 700, 2500])
        db.drop_collection("c")
        db.create_collection("c", **({"capped": True, "size": 1 << 24, "max": self.most} if self.capped else {}))
        self.now, self.next, self.txns = {}, 0, []
        self.insert(n)

    def claimed(self):
        return set().union(*(t.touched for t in self.txns))

    def fresh(self, n):
        self.next += n
        return [{"_id": i, "v": 0, "k": i % 7} for i in range(self.next - n, self.next)]

    def insert(self, n):
        docs = self.fresh(n)
        # some _ids that were removed come back
        gone = [i for i in R.sample(range(self.next), min(5, self.next)) if i not in self.now and i not in self.claimed() and i < self.next - n]
        docs += [{"_id": i, "v": -1, "k": i % 7} for i in gone]
        if docs:
            db.c.insert_many(docs)
        self.now.update((d["_id"], d) for d in docs)
        while self.capped and len(self.now) > self.most:
            del self.now[next(iter(self.now))]

    def some(self):
        """A range of _ids that no transaction has claimed: a few or nearly all."""
        a = R.randrange(self.next + 1)
        b = R.choice([a + 1, a + 30, a + 1000, self.next])
        held = self.claimed()
        return [i for i in self.now if a <= i < b and i not in held]

    def write(self):
        k, ids = R.random(), self.some()
        if k < .4:
            self.insert(R.choice([1, 10, 600]))
        elif k < .75 or self.capped:
            db.c.update_many({"_id": {"$in": ids}}, {"$inc": {"v": 1}})
            self.now.update((i, {**self.now[i], "v": self.now[i]["v"] + 1}) for i in ids)
        else:
            if R.random() < .2:
                held = self.claimed()
                ids = [i for i in self.now if i not in held]
            db.c.delete_many({"_id": {"$in": ids}})
            for i in ids:
                del self.now[i]


class Txn:
    def __init__(self, w):
        self.w, self.touched, self.cursors = w, set(), []
        self.s = client.start_session()
        self.s.start_transaction()
        db.c.find_one({"_id": 0}, session=self.s)
        self.began = dict(w.now)  # what others may have changed since
        self.docs = dict(w.now)

    def write(self):
        if self.w.capped:
            return
        k = R.random()
        # what others have changed since would be a conflict
        ids = [i for i in self.w.some() if self.w.now[i] is self.began.get(i)] + R.sample(sorted(self.touched & self.docs.keys()), min(3, len(self.touched & self.docs.keys())))
        ids = [i for i in ids if i in self.docs]
        if k < .5:
            new = self.w.fresh(R.choice([1, 10, 700, 1500]))
            db.c.insert_many(new, session=self.s)
            self.docs.update((d["_id"], d) for d in new)
            ids = [d["_id"] for d in new]
        elif k < .8:
            db.c.update_many({"_id": {"$in": ids}}, {"$inc": {"v": 100}}, session=self.s)
            self.docs.update((i, {**self.docs[i], "v": self.docs[i]["v"] + 100}) for i in ids)
        else:
            db.c.delete_many({"_id": {"$in": ids}}, session=self.s)
            for i in ids:
                del self.docs[i]
        self.touched.update(ids)
        for c in self.cursors:
            c[2].update(ids)

    def read(self):
        k = R.random()
        if k < .3 and len(self.cursors) < 2:
            back = R.random() < .5
            c = db.c.find({}, session=self.s, batch_size=R.choice([2, 100, 600])).sort("$natural", -1 if back else 1)
            self.cursors.append((c, dict(self.docs), set(), [], back))
        elif k < .6 and self.cursors:
            self.go_on(self.cursors[0], R.choice([1, 300, 1 << 30]))
        else:
            look(self.docs, self.w, session=self.s)

    def go_on(self, cursor, n):
        """Reads on in a cursor. What the transaction has changed since it was opened may be there as it was or as it is."""
        c, docs, changed, got, back = cursor
        for d in c:
            got.append(d)
            n -= 1
            if n == 0:
                return
        self.cursors.remove(cursor)
        same("a cursor's _ids, each once", len({d["_id"] for d in got}), len(got))
        still = [d for d in got if d["_id"] not in changed]
        want = [d for i, d in docs.items() if i not in changed]
        if self.w.capped:
            same("a cursor on a capped collection", still, want[::-1] if back else want)
        by_id = lambda d: d["_id"]
        same("a cursor", sorted(still, key=by_id), sorted(want, key=by_id))

    def end(self):
        for c in list(self.cursors):
            self.go_on(c, 1 << 30)
        look(self.docs, self.w, session=self.s)
        self.w.txns.remove(self)
        if R.random() < .5:
            self.s.commit_transaction()
            for i in self.touched:
                self.w.now.pop(i, None)
                if i in self.docs:
                    self.w.now[i] = self.docs[i]
        else:
            self.s.abort_transaction()
        self.s.end_session()


def look(docs, w, **how):
    """Reads in many ways what must be `docs`."""
    by_id = lambda d: d["_id"]
    want = sorted(docs.values(), key=by_id)
    ahead = list(db.c.find({}, **how).sort("$natural", 1))
    if w.capped:
        same("a scan of a capped collection", ahead, list(docs.values()))
    same("a scan", sorted(ahead, key=by_id), want)
    same("a scan backwards", list(db.c.find({}, **how).sort("$natural", -1)), ahead[::-1])
    k = R.randrange(7)
    same("a scan with a filter", sorted(db.c.find({"k": k}, **how), key=by_id), [d for d in want if d["k"] == k])
    same("a scan with a limit", list(db.c.find({}, **how).sort("$natural", 1).limit(3)), ahead[:3])
    same("$count", [x["n"] for x in db.c.aggregate([{"$match": {"v": {"$gte": -1}}}, {"$count": "n"}], **how)], [len(want)] if want else [])
    same("$sum", [x["v"] for x in db.c.aggregate([{"$group": {"_id": None, "v": {"$sum": "$v"}}}], **how)], [sum(d["v"] for d in want)] if want else [])
    ids = [R.randrange(w.next + 1) for _ in range(20)]
    for i in ids[:5]:
        same("find by _id", db.c.find_one({"_id": i}, **how), docs.get(i))
    same("find by $in", sorted(db.c.find({"_id": {"$in": ids}}, **how), key=by_id), [docs[i] for i in sorted(set(ids)) if i in docs])
    same("sort by _id", list(db.c.find({}, **how).sort("_id", 1)), want)


INDEXES = [([("a", 1)], {}), ([("a", -1), ("b", 1)], {}), ([("b", 1), ("a", 1), ("_id", 1)], {}), ([("a", 1)], {"sparse": True}), ([("b", 1)], {"partialFilterExpression": {"a": {"$gte": 5}}}), ([("$**", 1)], {}),
           ([("w.$**", 1)], {}), ([("t", "text")], {}), ([("g", "2dsphere")], {}), ([("b", "hashed")], {}), ([("w.x", 1), ("a", 1)], {}), ([("u", 1)], {"unique": True}), ([("a", 1)], {"collation": {"locale": "en", "strength": 2}})]
WORDS = ["red", "green", "blue", "grey"]


def value():
    return R.choice([R.randrange(12), R.randrange(12), float(R.randrange(12)), [R.randrange(12) for _ in range(R.randrange(4))], R.choice(WORDS), R.choice(WORDS).upper(), None])


class Indexed:
    """A collection with indexes of many kinds, some of which come and go."""
    def __init__(self):
        db.drop_collection("i")
        self.c, self.next, self.n, self.mine = db.i, 0, 0, set()
        self.insert(R.choice([5, 300, 1200]))
        for _ in range(R.randrange(1, 5)):
            self.index()

    def index(self):
        old = [i for i in self.c.index_information() if i != "_id_"]
        if len(old) > 4 or old and R.random() < .2:
            return self.c.drop_index(R.choice(old), maxTimeMS=300)
        keys, options = R.choice(INDEXES)
        self.n += 1
        try:
            # some have the name of one that is gone, and other keys
            self.c.create_index(keys, name=R.choice(["x", f"i{self.n}"]), maxTimeMS=300, **options)
        except OperationFailure as e:
            if e.code not in (50, 67, 85, 86):
                raise

    def doc(self, i):
        d = {"_id": i, "b": R.randrange(6), "n": 0, "u": R.choice([i, float(i)]), "t": " ".join(R.sample(WORDS, 2)), "g": [R.randrange(-20, 20), R.randrange(-20, 20)], "w": {"x": R.randrange(9), "y": R.randrange(9)}}
        return d if R.random() < .2 else {**d, "a": value()}

    def insert(self, n, **how):
        gone = set(R.sample(range(self.next), min(4, self.next))) - set(self.c.distinct("_id")) - self.mine if not how else []
        self.next += n
        if how:
            self.mine.update(range(self.next - n, self.next))  # which others do not see
        self.c.insert_many([self.doc(i) for i in [*gone, *range(self.next - n, self.next)]], **how)

    def write(self, own=False, **how):
        """Most changes leave all keys as they are. A transaction keeps to every fifth document, which others leave alone."""
        k, a = R.random(), R.randrange(self.next)
        some = {"_id": {"$gte": a, "$lt": a + R.choice([1, 30, 2000]), "$mod": [5, 0]} if own else {"$gte": a, "$lt": a + R.choice([1, 30, 2000]), "$not": {"$mod": [5, 0]}}}
        if k < .4:
            self.c.update_many(some, {"$inc": {"n": 1}}, **how)
        elif k < .5:
            self.c.update_many(some, [{"$set": {"a": {"$cond": [{"$isNumber": "$a"}, {"$toDouble": "$a"}, "$a"]}}}], **how)  # the same key for another value
        elif k < .7:
            field = R.choice(["a", "b", "w.x", "t", "g", "u"])
            new = {"a": value(), "b": R.randrange(6), "w.x": R.randrange(9), "t": R.choice(WORDS), "g": [R.randrange(-20, 20), 0], "u": -R.randrange(1, 1 << 40)}[field]
            (self.c.update_one if field == "u" else self.c.update_many)(some, {"$set": {field: new}}, **how)
        elif k < .75:
            self.c.update_many(some, {"$unset": {"a": 1}}, **how)
        elif k < .85:
            self.c.delete_many(some, **how)
        elif k < .88 and not own:
            self.c.delete_many({"_id": {"$not": {"$mod": [5, 0]}}})
        elif k < .95:
            self.insert(R.choice([1, 50]), **how)
        elif not own:
            self.index()


def query():
    a, b, x = R.randrange(12), R.randrange(6), R.randrange(9)
    parts = [{"a": a}, {"a": {"$gte": a}}, {"a": {"$gte": a, "$lt": a + 3}}, {"a": {"$in": [a, R.choice(WORDS), None]}}, {"a": R.choice(WORDS)}, {"a": {"$exists": True}}, {"b": b}, {"b": {"$gt": b}}, {"b": b, "a": {"$gte": 5}}, {"w.x": x}, {"w.y": {"$lt": x}}, {"n": 0}, {"n": {"$gte": 1}},
             {"g": {"$geoWithin": {"$centerSphere": [[a, b], .1]}}}, {"u": {"$lt": a * 9}}, {"$or": [{"a": a}, {"w.x": x}]}, {"$or": [{"b": b}, {"_id": a}]}, {"a": {"$ne": a}}, {"_id": {"$gt": a * 30}}]
    return {"$and": R.sample(parts, R.choice([1, 1, 2]))}


def by_index(c, was, words, **how):
    """What indexes find in a snapshot. `was`: all that is in it."""
    plain = lambda docs: sorted(map(repr, docs))
    same("a scan", plain(c.find({}, **how).hint([("$natural", 1)])), plain(was))
    for _ in range(4):
        q = query()
        scan = lambda *p: c.find(q, *p, **how).hint([("$natural", 1)])
        found = list(scan())
        same(f"find {q}", plain(c.find(q, **how)), plain(found))
        same(f"count {q}", c.count_documents(q, **how), len(found))
        order = R.choice([[("a", 1), ("_id", 1)], [("b", -1), ("a", -1), ("_id", -1)], [("_id", 1)], [("w.x", 1), ("_id", 1)]])
        n = R.choice([0, 0, 5])
        same(f"find {q} sorted by {order}", list(map(repr, c.find(q, **how).sort(order).limit(n))), list(map(repr, scan().sort(order).limit(n))))
        # b is always there, so an index may answer without the documents
        q = {"$and": [q, {"b": {"$gte": 0}}]}
        only = {"_id": 0, "b": 1}
        same(f"find only b by {q}", plain(c.find(q, only, **how)), plain(scan(only)))
        q = {"a": {"$gte": R.randrange(12)}, "b": R.randrange(6)}
        only = {"_id": 0, "a": 1, "b": 1}
        order = lambda docs: sorted(repr(sorted(d.items())) for d in docs)
        same(f"find only a and b by {q}", order(c.find(q, only, **how)), order(scan(only)))
    w = R.choice(WORDS)
    case = {"locale": "en", "strength": 2}
    same(f"find {w} or {w.upper()}", plain(c.find({"a": w}, **how).collation(case)), plain(c.find({"a": w}, **how).collation(case).hint([("$natural", 1)])))
    if words:
        same(f"find the text {w}", plain(c.find({"$text": {"$search": w}}, **how)), plain(d for d in was if w in d["t"].split()))


def beside_indexes():
    w = Indexed()
    own = R.random() < .6
    with client.start_session(snapshot=not own) as s:
        if own:
            s.start_transaction()
        c, cursors = w.c, []
        was = list(c.find({}, session=s).hint([("$natural", 1)]))
        words = any(i.get("textIndexVersion") for i in c.index_information().values())
        for _ in range(12):
            for _ in range(R.randrange(4)):
                try:
                    w.write()
                except OperationFailure as e:
                    if e.code not in (11000, 50):
                        raise
            if own and R.random() < .3:
                w.write(True, session=s)
                was = list(c.find({}, session=s).hint([("$natural", 1)]))
                cursors = []
            by_index(c, was, words and any(i.get("textIndexVersion") for i in c.index_information().values()), session=s)
            if R.random() < .5:
                q = query()
                cur = c.find(q, session=s, batch_size=R.choice([2, 40]))
                cursors.append((q, cur, [d for _, d in zip(range(R.randrange(1, 60)), cur)], list(c.find(q, session=s).hint([("$natural", 1)]))))
            elif cursors:
                q, cur, got, want = cursors.pop(0)
                try:
                    got += cur
                except OperationFailure as e:
                    if e.code != 175:  # its index is gone
                        raise
                    continue
                same(f"a cursor for {q}", sorted(map(repr, got)), sorted(map(repr, want)))


def index_made_later():
    """An index that was made after others changed its field knows nothing of what a snapshot from before sees there."""
    for n in 10, 3000:
        db.drop_collection("later")
        c = db.later
        c.insert_many([{"_id": i, "k": i, "z": 0} for i in range(n)])
        with client.start_session(snapshot=True) as s:
            c.find_one({"_id": 1}, session=s)
            c.update_many({}, {"$inc": {"k": 10000}})
            c.create_index("k")
            for _ in range(3):
                same("find by a later index", list(c.find({"k": {"$lt": 5}}, session=s).hint("k_1")), [{"_id": i, "k": i, "z": 0} for i in range(5)])
                c.update_many({"_id": {"$gt": 5}}, {"$inc": {"z": 1}})


def types_forgotten():
    """Keys do not tell 2 from 2.0. What an index notes of its numbers' types starts anew when the collection is emptied, and one
    made later never knew of those before: a snapshot's documents must still show their own numbers."""
    db.drop_collection("types")
    c, index = db.types, [("a", 1), ("w.x", 1)]
    olds = [2, 2.0, 2.5, -0.0, Int64(2), Int64(2**53 + 1), Decimal128("2.50")]
    for old in olds:
        for new in 5, 5.0, Int64(5), "five":
            for later, options in (False, {}), (True, {}), (False, {"sparse": True}):
                c.drop()
                c.insert_many([{"_id": i, "a": old, "w": {"x": old}} for i in range(3)])
                if not later:
                    c.create_index(index, **options)
                with client.start_session(snapshot=True) as s:
                    c.find_one({}, session=s)
                    if later:
                        c.update_many({}, {"$set": {"a": new, "w.x": new}})
                        c.create_index(index)
                    else:
                        c.delete_many({})
                        c.insert_one({"a": new, "w": {"x": new}})
                    q, only = {"a": {"$gte": -1}}, {"_id": 0, "a": 1, "w.x": 1}
                    what = f"{old!r} beside {new!r}, by an index made {'later' if later else 'before'} {options or ''}"
                    same(what, list(map(repr, c.find(q, only, session=s).hint(index))), [repr({"a": old, "w": {"x": old}})] * 3)
                    by = [{"$match": q}, {"$group": {"_id": "$a", "most": {"$max": "$w.x"}}}]
                    same(f"groups of {what}", list(map(repr, c.aggregate(by, session=s, hint=dict(index)))), [repr({"_id": old, "most": old})])


def reads_little():
    """Changes by others that leave the keys alone must not be gone through for each find by an index."""
    looked = lambda: client.admin.command("serverStatus")["metrics"]["queryExecutor"]["scannedObjects"]
    db.drop_collection("little")
    c = db.little
    c.create_index("k")
    c.insert_many([{"_id": i, "k": i, "n": 0} for i in range(5000)])
    with client.start_session() as s, s.start_transaction():
        c.find_one({"_id": 1}, session=s)
        c.update_many({}, {"$inc": {"n": 1}})
        c.insert_many([{"_id": i, "k": i, "n": 0} for i in range(5000, 7000)])
        before = looked()
        for i in range(20):
            same("find by an index", list(c.find({"k": i}, session=s)), [{"_id": i, "k": i, "n": 0}])
        n = looked() - before
        if n > 1000:
            sys.exit(f"20 finds by an index in a transaction looked at {n} documents")


end, rounds = time.time() + seconds, 0
try:
    index_made_later()
    types_forgotten()
    reads_little()
    while time.time() < end:
        beside_indexes()
        w = World(R.choice([0, 5, 600, 3000]))
        rounds += 1
        for _ in range(60):
            k = R.random()
            if k < .1 and len(w.txns) < 3:
                w.txns.append(Txn(w))
            elif k < .4 or not w.txns:
                w.write()
            elif k < .6:
                R.choice(w.txns).write()
            elif k < .92:
                R.choice(w.txns).read()
            else:
                R.choice(w.txns).end()
        with client.start_session(snapshot=True) as s:
            # one moment outside of a transaction, read again after others have written
            db.c.find_one({"_id": 0}, session=s)
            then = dict(w.now)
            for _ in range(3):
                w.write()
                look(then, w, session=s)
        while w.txns:
            w.txns[0].end()
        look(w.now, w)
except OperationFailure as e:
    sys.exit(f"seed {seed}: {e}")
print(f"seed {seed}: {rounds * 2} collections, {checks} answers as expected")
