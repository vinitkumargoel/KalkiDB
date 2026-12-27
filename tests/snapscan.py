#!/usr/bin/env python3
"""Reads in transactions and at older moments, compared with a simple model: a copy of the collection from when the snapshot was
taken, with the transaction's own changes made to it. Meanwhile other clients insert, change and remove documents, now and then
all of them. Half of the collections are capped, so that their oldest documents go.

Usage: snapscan.py <port of a replica set's primary> [seconds] [seed]
"""
import random
import sys
import time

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


end, rounds = time.time() + seconds, 0
try:
    while time.time() < end:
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
print(f"seed {seed}: {rounds} collections, {checks} answers as expected")
