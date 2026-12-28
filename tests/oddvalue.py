#!/usr/bin/env python3
"""Values that an index has to be careful with (arrays, texts longer than a key, decimals, documents) come and go among plain ones, by
every kind of write, in transactions that are committed or given up, and beside restarts and kills. Sorts, pages, distinct, the
latest of each group and counts by an index must say what a look at all documents says, and MongoDB, if its port is given. What a
transaction or a snapshot saw at first it must see to the end. Once the odd values are gone the first documents of a sort must be
had without reading more, and also with long texts that are still there, unless they begin alike.

Usage: oddvalue.py <server binary> <port> [seconds] [seed] [port of a MongoDB]
Build the server with --features tiny-segments too: that one saves the indexes of small collections.
"""
import atexit
import os
import random
import re
import shutil
import signal
import subprocess
import sys
import tempfile
import threading
import time
from fractions import Fraction

from bson import Decimal128, Int64
from pymongo import DeleteOne, InsertOne, MongoClient, ReplaceOne, UpdateOne
from pymongo.errors import BulkWriteError, OperationFailure

binary, port = sys.argv[1], int(sys.argv[2])
seconds = float(sys.argv[3]) if len(sys.argv) > 3 else 30
seed = int(sys.argv[4]) if len(sys.argv) > 4 else random.randrange(1 << 30)
R = random.Random(seed)
real = MongoClient("127.0.0.1", int(sys.argv[5]), directConnection=True) if len(sys.argv) > 5 else None
root = tempfile.mkdtemp(prefix="oddvalue")
stats = dict(rounds=0, starts=0, asked=0, transactions=0, quick=0, beside=0)
server = None


@atexit.register
def end():
    if server and server.poll() is None:
        server.kill()
        server.wait()
    shutil.rmtree(root, ignore_errors=True)


def fail(*what):
    print(f"seed {seed}: WRONG", *(re.sub(r"(.)\1{20,}", lambda m: f"<{len(m[0])} {m[1]}>", str(x))[:3000] for x in what))
    sys.exit(1)


def start(member):
    global server
    stats["starts"] += 1
    log = open(f"{root}/log", "a")
    server = subprocess.Popen([binary, "--port", str(port), "--dbpath", f"{root}/data", "--dashboard", "off"] + (["--replSet", "rs"] if member else []), stdout=log, stderr=log)
    c = MongoClient("127.0.0.1", port, directConnection=True, serverSelectionTimeoutMS=20000)
    c.admin.command("ping")
    if member:
        try: c.admin.command("replSetInitiate", {"_id": "rs", "members": [{"_id": 0, "host": f"127.0.0.1:{port}"}]})
        except OperationFailure: pass
        while not c.admin.command("hello")["isWritablePrimary"]: time.sleep(.02)
        c = MongoClient("127.0.0.1", port, directConnection=True)  # the first one takes it for a server alone
        c.admin.command("ping")
    return c


def stop(how):
    server.send_signal(how)
    server.wait(60)


# ---- values and their order ----

def place(v, high=False):
    """Where a value stands in a sort; an array counts as its lowest or highest item."""
    if isinstance(v, list): return (max if high else min)(map(item, v)) if v else (0,)
    return item(v)


def item(v):
    if v is None: return (1,)
    if isinstance(v, bool): return (6, v)
    if isinstance(v, Decimal128): return (2, Fraction(v.to_decimal()))
    if isinstance(v, (int, float)): return (2, Fraction(v))
    if isinstance(v, str): return (3, v.encode())
    if isinstance(v, dict): return (4, repr(v))
    if isinstance(v, list): return (5, repr(v))
    raise TypeError(v)


BEGIN = ["p" * 1100, "p" * 1003, "q" * 1008, "é" * 510]


def long():
    if R.random() < .3: return chr(97 + R.randrange(26)) * R.choice([1005, 1006, 1007, 1021, 1022, 1023, 1024, 1500, 4000])
    if R.random() < .5: return R.choice("abcxyz") + str(R.randrange(50)) + "w" * 1200
    return R.choice(BEGIN) + R.choice(["", "a", "b", "\0", "c" * 14, "c" * 15, "c" * 40 + str(R.randrange(3))])


def plain():
    return R.choice(["done", "new", "", "a", f"title {R.randrange(1000)}", f"title {R.randrange(1000)}", f"title {R.randrange(1000)}"])


KINDS = {
    "long": long,
    "array": lambda: R.choice([["done"], ["new", "a"], [], [1, "a"], [plain(), plain()], [long(), "a"], [["a"]]]),
    "other": lambda: R.choice([Decimal128("2.5"), Decimal128("7"), {"x": R.randrange(3)}, -0.0, {}]),
    "number": lambda: R.choice([2.5, Int64(7), 7, None]),
}


def document(i, kinds, odd):
    d = {"_id": i, "g": R.randrange(6), "s": plain(), "n": R.randrange(20), "u": i}
    for f in "gsn":
        if R.random() < odd and (f != "g" or R.random() < .2):
            v = KINDS[R.choice(kinds)]()
            if not (isinstance(v, list) and any(isinstance(x, list) for x in d.values())): d[f] = v
    return d


INDEXES = [
    ([("s", 1)], {}), ([("s", -1)], {}), ([("g", 1), ("s", 1)], {}), ([("g", 1), ("s", -1)], {}), ([("s", 1), ("_id", 1)], {}), ([("n", 1)], {}), ([("g", 1), ("n", -1)], {}), ([("n", 1), ("s", 1)], {}),
    ([("s", 1), ("u", 1)], {"unique": True}), ([("s", 1), ("n", 1)], {"partialFilterExpression": {"g": {"$gte": 2}}}), ([("s", 1), ("g", -1)], {"sparse": True}),
]


# ---- questions ----

def some(docs, f):
    """A value of the field, as often as not an odd one."""
    if not docs: return "a"
    v = R.choice(docs).get(f)
    if R.random() < .3:
        odd = [d[f] for d in docs if isinstance(d.get(f), str) and len(d[f]) > 900]
        v = R.choice(odd or [v])
    return R.choice(v) if isinstance(v, list) and v and R.random() < .8 else v


def question(docs):
    """A command, and what makes answers comparable: equal ones may come in any order."""
    k = R.random()
    if k < .45:
        sort = R.choice([k for k, _ in INDEXES] + [[("s", 1)], [("s", -1)]])
        turn = R.choice([1, -1])
        sort = [(f, d * turn) for f, d in sort][:R.choice([1, 2])]
        q = R.choice([{}, {}, {"g": R.randrange(6)}, {"s": {R.choice(["$gt", "$gte", "$lt", "$lte"]): some(docs, "s")}}, {"s": some(docs, "s")}, {"n": {"$gte": R.randrange(20)}}, {"g": {"$in": [1, 3]}}])
        if R.random() < .3:  # the next page
            f, d = sort[0]
            last, op = R.choice(docs) if docs else {"_id": 0}, "$gt" if d > 0 else "$lt"
            sort = [(f, d), ("_id", d)]
            q = {"$or": [{f: {op: last.get(f)}}, {f: last.get(f), "_id": {op: last["_id"]}}]}
        cmd = {"find": "c", "filter": q, "sort": dict(sort), "limit": R.choice([1, 5, 20, 1000]), "skip": R.choice([0, 0, 3])}
        return cmd, lambda r: [tuple(place(d.get(f), n < 0) for f, n in sort) for d in r["cursor"]["firstBatch"]], [("nothing twice", lambda r: len({repr(d["_id"]) for d in r["cursor"]["firstBatch"]}) == len(r["cursor"]["firstBatch"]))]
    if k < .6:
        f = R.choice("ssgn")
        q = R.choice([{}, {}, {"g": R.randrange(6)}, {f: {"$gte": some(docs, f)}}, {f: {"$lt": some(docs, f)}}])
        return {"distinct": "c", "key": f, "query": q}, lambda r: sorted(set(map(item, r["values"]))), []
    if k < .75:
        a, b = R.choice([("g", "s"), ("g", "n"), ("n", "s"), ("s", "g")])
        way, last = R.choice([1, -1]), R.random() < .4
        m = R.choice([[], [], [{"$match": {a: {"$gte": some(docs, a)}}}]])
        one = {"$last" if last else "$first": "$" + b}
        high = (way < 0) != last
        cmd = {"aggregate": "c", "pipeline": m + [{"$sort": {a: 1, b: way}}, {"$group": {"_id": "$" + a, "v": one}}], "cursor": {"batchSize": 100000}}
        # (documents with an array in the first field stand among others, and whose group comes when is open)
        if any(isinstance(d.get(a), list) or d.get(a) is None for d in docs): cmd["pipeline"] = m + [{"$group": {"_id": "$" + a, "n": {"$sum": 1}}}]
        return cmd, lambda r: sorted((item(d["_id"]), place(d["v"], high) if "v" in d and d["v"] is not None else d.get("n", 0)) for d in r["cursor"]["firstBatch"]), []
    f = R.choice("ssn")
    v = lambda: some(docs, f)
    q = {f: R.choice([v(), v(), "done", {"$in": [v(), v(), "new"]}, {"$gte": v()}, {"$lt": v()}, {"$gt": v(), "$lt": v()}, {"$ne": v()}])}
    if R.random() < .3: q["g"] = R.randrange(6)
    if R.random() < .5: return {"count": "c", "query": q}, lambda r: r["n"], []
    return {"aggregate": "c", "pipeline": [{"$match": q}, {"$count": "n"}], "cursor": {}}, lambda r: [d["n"] for d in r["cursor"]["firstBatch"]], []


def ask(c, cmd, **o):
    try: return c.t.command(cmd, **o)
    except OperationFailure as e: return e.code


def apart(a, b):
    """The first place where two answers differ."""
    if not isinstance(a, list) or not isinstance(b, list): return a, b
    n = next((n for n, x in enumerate(zip(a, b)) if x[0] != x[1]), min(len(a), len(b)))
    return f"item {n} of {len(a)} and {len(b)}:", a[n:n + 2], b[n:n + 2]


def check(c, docs, n, session=None):
    asked = []
    for _ in range(n):
        cmd, read, more = question(docs)
        stats["asked"] += 1
        got = ask(c, cmd, session=session)
        want = ask(c, {**cmd, "hint": {"$natural": 1}}, session=session)
        # (what MongoDB's distinct says of empty arrays and of arrays in arrays depends on its plan)
        varies = "distinct" in cmd and any(isinstance(v, list) and (not v or isinstance(v[0], list)) for d in docs for v in d.values())
        both = [want] + ([ask(real, cmd)] if real and not session and not varies else [])
        for w in both:
            if isinstance(got, int) or isinstance(w, int):
                if got != w: fail("errors differ", got, w, cmd)
            elif read(got) != read(w): fail("by an index" + (" (in a transaction)" if session else "") + ":", *apart(read(got), read(w)), "and by MongoDB" if w is not want else "and by a scan", cmd)
        if not isinstance(got, int):
            for what, ok in more:
                if not ok(got): fail(what, cmd)
        asked.append((cmd, read, got if isinstance(got, int) else read(got)))
    return asked


def quick(c, docs):
    """What the odd values keep the server from, and what not."""
    keys = [k["key"] for k in c.t.c.list_indexes()]
    texts = [d.get("s") for d in docs]
    if {"s": 1} not in [dict(k) for k in keys] or len(docs) < 100: return
    lengthy = {t.encode() for t in texts if isinstance(t, str) and len(t.encode()) > 950}
    if len({t[:950] for t in lengthy}) < len(lengthy) or any(isinstance(t, (list, dict)) for t in texts): return
    e = c.t.command({"explain": {"find": "c", "sort": {"s": 1}, "limit": 5}, "verbosity": "executionStats"})["executionStats"]
    stats["quick"] += 1
    if e["totalKeysExamined"] > 20 or e["totalDocsExamined"] > 20: return e
    return


# ---- changes ----

class Round:
    def __init__(self):
        self.member = R.random() < .6
        shutil.rmtree(f"{root}/data", ignore_errors=True)
        os.makedirs(f"{root}/data")
        self.c = start(self.member)
        self.n = R.choice([50, 300, 300, 1000, 1000] + [11000] * (R.random() < .3))
        self.kinds = R.sample(list(KINDS), R.choice([1, 1, 2, 4]))
        self.odd = R.choice([0, .003, .003, .05])
        self.next = self.n
        self.specs = R.sample(INDEXES, R.choice([2, 4, 6]))
        if R.random() < .7 and INDEXES[0] not in self.specs: self.specs.append(INDEXES[0])
        self.clients = [self.c] + ([real] if real else [])
        docs = [document(i, self.kinds, self.odd) for i in range(self.n)]
        early = R.random() < .5
        if real: real.t.c.drop()
        for c in self.clients:
            c.t.create_collection("c")
            if early: self.index(c)
            try: c.t.c.insert_many(docs, ordered=False)
            except BulkWriteError: pass
            if not early: self.index(c)
        self.tangled = set()

    def index(self, c):
        for k, o in self.specs:
            try: c.t.c.create_index(k, **o)
            except OperationFailure: pass

    def now(self):
        docs = list(self.c.t.c.find(hint={"$natural": 1}))
        if real:
            other = {repr(d["_id"]): repr(d) for d in real.t.c.find()}
            if other != {repr(d["_id"]): repr(d) for d in docs}: fail("other documents than in MongoDB", [(repr(d), other.get(repr(d["_id"]))) for d in docs if other.get(repr(d["_id"])) != repr(d)][:3], len(docs), len(other))
        return docs

    def ops(self, n):
        r, out = R.random(), []
        kinds, odd = self.kinds, R.choice([self.odd, .5, 0])
        for _ in range(n):
            i = R.randrange(self.next + 1)
            k = R.random()
            if k < .3:
                out.append(InsertOne(document(self.next, kinds, odd)))
                self.next += 1
            elif k < .55: out.append(ReplaceOne({"_id": i}, document(i, kinds, odd)))
            elif k < .7: out.append(UpdateOne({"_id": i}, {"$set": {R.choice("sn"): plain()}}))
            elif k < .8: out.append(UpdateOne({"_id": i, "s": {"$not": {"$type": "array"}}}, [{"$set": {"s": ["$s"]}}]))  # with the same key
            elif k < .9: out.append(UpdateOne({"_id": i, "s.0": {"$exists": True}}, [{"$set": {"s": {"$first": "$s"}}}]))
            else: out.append(DeleteOne({"_id": i}))
        return out

    def write(self, ops, session=None):
        for c in self.clients:
            for o in ops if session else [ops]:
                try: c.t.c.bulk_write([o] if session else o, ordered=False, session=session if c is self.c else None)
                except BulkWriteError as e:
                    if session: return False
        return True

    def tidy(self):
        """Takes every odd value away, or all but long texts that begin in different ways."""
        keep = R.random() < .5
        q = [{"s": {"$type": "array"}}, {"g": {"$type": "array"}}, {"n": {"$type": "array"}}, {"n": {"$type": ["decimal", "object", "string"]}}, {"s": {"$type": ["decimal", "object"]}}, {"g": {"$not": {"$type": "int"}}}, {"s": -0.0}, {"n": -0.0}]
        for c in self.clients:
            for x in q:
                c.t.c.delete_many(x) if keep else c.t.c.update_many(x, {"$set": {"s": "x", "g": 1, "n": 3}})
            c.t.c.delete_many({"$expr": {"$and": [{"$eq": [{"$type": "$s"}, "string"]}, {"$gt": [{"$strLenBytes": "$s"}, 900]}]}})
            if keep: c.t.c.insert_many([{"_id": f"long{self.next}-{i}", "g": 1, "n": 1, "s": f"{x}{self.next}" + x * 1500, "u": f"{self.next}{i}"} for i, x in enumerate("abc")])
        self.next += 1

    def transaction(self):
        stats["transactions"] += 1
        c = self.c
        with c.start_session() as s:
            s.start_transaction()
            docs = list(c.t.c.find(hint={"$natural": 1}, session=s))
            asked = check(c, docs, 8, s)
            others = self.ops(R.choice([1, 30]))
            self.write(others)
            if R.random() < .5: self.tidy()
            for cmd, read, was in asked:
                got = ask(c, cmd, session=s)
                got = got if isinstance(got, int) else read(got)
                if got != was: fail("a transaction sees something else later:", got, "before:", was, cmd)
            mine = [document(f"own{self.next}-{i}", self.kinds, .4) for i in range(4)]
            self.next += 1
            try:
                c.t.c.insert_many(mine, session=s)
                gone = [d["_id"] for d in R.sample(docs, min(5, len(docs)))]
                c.t.c.delete_many({"_id": {"$in": gone}}, session=s)
                check(c, docs + mine, 8, s)
                if R.random() < .5: return s.abort_transaction()
                s.commit_transaction()
            except (OperationFailure, BulkWriteError) as e:
                # two arrays, the same unique key, or changed by others meanwhile
                return
        if real:
            real.t.c.insert_many(mine)
            real.t.c.delete_many({"_id": {"$in": gone}})

    def snapshot(self):
        c = self.c
        with c.start_session(snapshot=True) as s:
            docs = list(c.t.c.find(hint={"$natural": 1}, session=s))
            asked = check(c, docs, 6, s)
            self.tidy()
            self.write(self.ops(20))
            for cmd, read, was in asked:
                got = ask(c, cmd, session=s)
                got = got if isinstance(got, int) else read(got)
                if got != was: fail("a snapshot changes:", got, "before:", was, cmd)

    def run(self):
        for _ in range(R.choice([3, 8])):
            k = R.random()
            if k < .5: self.write(self.ops(R.choice([1, 5, 100])))
            elif k < .65: self.tidy()
            elif k < .85 and self.member: self.transaction() if R.random() < .7 else self.snapshot()
            elif k < .93: self.again(R.choice([signal.SIGTERM, signal.SIGKILL]))
            else:
                for c in self.clients: c.t.c.drop_indexes()
                self.index(self.c)
                if real: self.index(real)
            docs = self.now()
            check(self.c, docs, 25)
        if self.odd == 0 or R.random() < .5:
            self.tidy()
            if R.random() < .5: self.again(signal.SIGTERM)
            docs = self.now()
            check(self.c, docs, 15)
            # a snapshot that somebody asked for is kept for minutes, and until then so is what it may see
            if not self.member and (e := quick(self.c, docs)): fail("reads too much", e)
        if R.random() < .3: self.busy()

    def again(self, how):
        stop(how)
        self.c = start(self.member)
        self.clients[0] = self.c

    def busy(self):
        """What nobody changes, amid odd values that come and go."""
        t = self.c.t.busy
        t.drop()
        for k in ([("s", 1)], [("g", 1), ("s", -1)], [("s", 1), ("_id", 1)]): t.create_index(k)
        kept = [{"_id": i, "g": i % 5, "s": f"b{i:05}"} for i in range(3000)] + [{"_id": f"l{i}", "g": 5, "s": f"b{i}" + "l" * 1200} for i in range(9)] + [{"_id": f"a{i}", "g": 7, "s": f"a{i:04}"} for i in range(1000)]
        t.insert_many(kept)
        t.insert_many([{"_id": f"t{i}", "g": 7, "s": f"t{i}"} for i in range(30)])  # these are now an array, now its first item
        first = sorted(place(d["s"]) for d in kept)
        until, faults = time.time() + 1.5, []

        def write(k):
            r, w = random.Random(seed + k), MongoClient("127.0.0.1", port, directConnection=True).t.busy
            try:
                while time.time() < until:
                    i = f"w{k}-{r.randrange(5)}"
                    v = r.choice([["c", "d"], "c" * 1100 + r.choice("abc"), Decimal128("1") if r.random() < .1 else "c", "c", "c" + str(k)])
                    if isinstance(v, Decimal128): w.insert_one({"_id": i + "d", "g": 9, "s": "c"}), w.update_one({"_id": i + "d"}, {"$set": {"s": {"z": 1}}}), w.delete_one({"_id": i + "d"})
                    w.replace_one({"_id": i}, {"g": 9, "s": v if not isinstance(v, Decimal128) else "c"}, upsert=True)
                    if r.random() < .5: w.delete_many({"_id": {"$regex": f"^w{k}"}})
                    i = f"t{r.randrange(10) * 3 + k}"
                    w.update_one({"_id": i}, {"$set": {"s": r.choice([i, [i, i + "y"], [i]])}})
            except Exception as e: faults.append(repr(e))

        threads = [threading.Thread(target=write, args=(k,)) for k in range(3)]
        [x.start() for x in threads]
        while time.time() < until:
            n = R.choice([5, 100, 3009])
            got = [place(d["s"]) for d in t.find({}).sort("s", 1).limit(n)]
            if got != first[:n]: fail("beside writers: a sort", n, len(got))
            got = [place(d["s"]) for d in t.find({"s": {"$gt": first[50][1].decode()}}).sort([("s", 1), ("_id", 1)]).limit(n)]
            if got[:2900] != first[51:51 + n][:2900]: fail("beside writers: a page", n, len(got))
            got = {item(v) for v in t.distinct("s")}
            if not got >= set(first): fail("beside writers: distinct", sorted(set(first) - got)[:3])
            got = {d["_id"]: d["v"] for d in t.aggregate([{"$sort": {"g": 1, "s": -1}}, {"$group": {"_id": "$g", "v": {"$first": "$s"}}}])}
            if any(got.get(g) != f"b{2995 + g:05}" for g in range(5)): fail("beside writers: the latest of a group", got)
            if (got := t.count_documents({"s": {"$gte": "b", "$lt": "bzz"}})) != 3009: fail("beside writers: a count", got)
            if (got := t.count_documents({"g": 3})) != 600: fail("beside writers: a count", got)
            if (got := t.count_documents({"g": 7})) != 1030: fail("beside writers: a count of what has arrays at times", got)
            got = [d["s"] for d in t.find({"g": 7}, {"_id": 0, "s": 1}, batch_size=R.choice([50, 5000]))]
            if len(got) != 1030 or any(s[-1] == "y" for s in got if isinstance(s, str)): fail("beside writers: what has arrays at times", len(got), [s for s in got if s[0] == "t"])
            stats["beside"] += 1
        [x.join() for x in threads]
        if faults: fail(faults[0])


until = time.time() + seconds
while time.time() < until:
    r = Round()
    r.run()
    stop(signal.SIGKILL)
    stats["rounds"] += 1
print(f"seed {seed}:", ", ".join(f"{v} {k}" for k, v in stats.items()), "- all right")
