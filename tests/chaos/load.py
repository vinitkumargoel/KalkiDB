"""Many clients that write, read and move things in transactions and keep a record of what they were told.
Load.start() begins, Load.stop() returns the record, judge() compares it with what the servers hold in the end."""
import collections, hashlib, itertools, multiprocessing as mp, os, random, threading, time
import pymongo
from bson.raw_bson import RawBSONDocument
from pymongo import ReturnDocument
from pymongo.errors import ConnectionFailure, OperationFailure, PyMongoError, WriteConcernError
from pymongo.read_concern import ReadConcern
from pymongo.read_preferences import ReadPreference, SecondaryPreferred
from pymongo.write_concern import WriteConcern
import history
from history import Txn

LISTS = ["app.la0", "app.la1", "other.la2"]  # lists live in several collections and databases
ACCOUNTS, MONEY, TICKETS = 40, 1000, 60
MAJORITY = WriteConcern("majority", wtimeout=6000, j=True)
# What a server in trouble may answer. Anything else is a failure of the test, whatever is going on.
TROUBLE = {6, 7, 9001, 24, 50, 64, 79, 89, 91, 100, 112, 133, 134, 136, 175, 189, 237, 246, 251, 262, 290, 11600, 11601, 11602, 10107, 13435, 13436, 43}
DISK = {8, 14031, 12, 39, 74, 1}  # with a full or failing disk, also these


class Wrong(Exception):
    pass


class Worker:
    def __init__(self, uri, seed, n, stop, clock, opts):
        self.R, self.n, self.stop, self.clock, self.opts = random.Random(f"{seed}/{n}"), n, stop, clock, opts
        self.uri, self.log, self.errors, self.count, self.values = uri, [], collections.Counter(), collections.Counter(), itertools.count(n * 10_000_000 + 1)
        self.sure = WriteConcern(1, j=True) if opts["alone"] else MAJORITY
        self.session, self.claims, self.ledger = f"w{n}", [], []

    def connect(self):
        self.c = pymongo.MongoClient(self.uri, serverSelectionTimeoutMS=8000, connectTimeoutMS=2000, socketTimeoutMS=9000, maxPoolSize=50, w=1, journal=True)

    def coll(self, name, rc=None, wc=0, pref=None):
        d, c = name.split(".")
        return self.c[d].get_collection(c, read_concern=rc, write_concern=self.sure if wc == 0 else wc, read_preference=pref)

    def key(self):
        # keys come into use and fall out of use, so lists stay short and there are always a few that everybody fights over
        return int((time.time() - self.clock) * self.opts["turnover"]) + self.R.choice([0, 0, 0, 1, 1, 2, 3, 4, 5])

    def place(self, k):
        return LISTS[k % len(LISTS)]

    def run(self, until):
        self.connect()
        kinds = [(self.lists, 50), (self.append, 12), (self.exact_read, 6), (self.transfer, 12), (self.audit, 6), (self.ticket, 8), (self.claim, 4), (self.causal, 5), (self.old_snapshot, 3)]
        kinds = [(f, w) for f, w in kinds if f.__name__ not in self.opts["without"]]
        fs, ws = zip(*kinds)
        while not self.stop.is_set() and time.time() < until:
            f = self.R.choices(fs, ws)[0]
            try:
                f()
                self.count[f.__name__] += 1
            except Wrong as e:
                self.errors[f"WRONG {f.__name__}: {e}"] += 1
            except PyMongoError as e:
                self.failure(f.__name__, e)
            if self.opts["pause"]:
                time.sleep(self.R.random() * self.opts["pause"])
        self.c.close()

    def failure(self, where, e):
        code = getattr(e, "code", None)
        if isinstance(e, ConnectionFailure) and code is None:
            code = 6
        fine = e.has_error_label("TransientTransactionError") or (self.opts["trouble"] and (code in TROUBLE or self.opts["disk"] and code in DISK))
        if code == 239 and self.opts["trouble"]:  # MongoDB still has them after a restart: a result of its own, so that it can't hide another
            self.errors["OLD SNAPSHOT"] += 1
            return
        self.errors[("" if fine else "UNEXPECTED ") + f"{where}: {code} {type(e).__name__}" + ("" if fine else f" {str(e).split(', full error')[0][:260]}")] += 1
        if code == 6 or isinstance(e, ConnectionFailure):
            time.sleep(0.05)

    def transaction(self, body, rc="snapshot", abort=0.0, causal=True):
        """Runs body(session) in a transaction. Returns (True committed | False not | None unknown, error)."""
        with self.c.start_session(causal_consistency=causal) as s:
            s.start_transaction(read_concern=ReadConcern(rc), write_concern=MAJORITY, max_commit_time_ms=6000)
            try:
                body(s)
                if self.R.random() < abort:
                    s.abort_transaction()
                    return False, None
            except PyMongoError as e:
                try:
                    s.abort_transaction()
                except PyMongoError:
                    pass
                return False, e
            except Wrong:
                s.abort_transaction()
                raise
            for again in range(4):
                try:
                    s.commit_transaction()
                    return True, None
                except PyMongoError as e:
                    err = e
                    if not e.has_error_label("UnknownTransactionCommitResult"):
                        break
            # A conflict found while committing is a sure no, but after a retry the driver may hide an earlier "maybe".
            return (False if not self.opts["trouble"] and err.has_error_label("TransientTransactionError") else None), err

    # ---- lists: the transactions the checker reasons about
    def lists(self):
        ops, R = [], self.R
        plan = [(R.random() < 0.5, self.key()) for _ in range(R.choice([1, 2, 2, 3, 3, 4, 6]))]

        def body(s):
            for write, k in plan:
                c = self.coll(self.place(k), wc=None)
                way = R.random()
                if write:
                    v = next(self.values)
                    if way < 0.7:
                        ops.append(("a", k, v))
                        c.update_one({"_id": k}, {"$push": {"l": v}}, upsert=True, session=s)
                    else:
                        d = c.find_one_and_update({"_id": k}, {"$push": {"l": v}}, upsert=True, return_document=ReturnDocument.BEFORE, session=s)
                        ops.append(("r", k, tuple(d["l"]) if d else ()))
                        ops.append(("a", k, v))
                elif way < 0.6:
                    d = c.find_one({"_id": k}, session=s)
                    ops.append(("r", k, tuple(d["l"]) if d else ()))
                else:  # several keys at once: they must all come from the same moment
                    ks = [x for x in range(k - 6, k + 7) if self.place(x) == self.place(k)]
                    q = {"_id": {"$in": ks}} if way < 0.8 else {"_id": {"$gte": ks[0], "$lte": ks[-1]}}
                    docs = c.find(q, session=s, batch_size=2) if way < 0.9 else c.aggregate([{"$match": q}], session=s)
                    found = {d["_id"]: tuple(d["l"]) for d in docs}
                    ops.extend(("r", x, found.get(x, ())) for x in ks)
                if R.random() < 0.1:
                    time.sleep(R.random() * 0.02)
        t0 = time.time()
        ok, e = self.transaction(body, abort=0.07)
        # A router may start a transaction at a time from before what others were told through another router.
        self.log.append(Txn(self.session, t0, time.time(), ok, ops, fresh=not self.opts["routers"]))
        # The driver drops an empty token, so another router cannot tell, with MongoDB neither, that a transaction has only read.
        if e and not (getattr(e, "code", None) == 50940 and all(o[0] == "r" for o in ops)):
            raise e

    def single(self, op, f, **o):
        ops, t0, ok, err = [], time.time(), None, None
        try:
            ops += f()
            ok = True
        except OperationFailure as e:
            err = e
        except PyMongoError as e:
            err = e
        self.log.append(Txn(self.session, t0, time.time(), ok, ops or op, what="single", **o))
        if err:
            raise err

    def append(self):
        k, v = self.key(), next(self.values)
        op = [("a", k, v)]

        def f():
            c = self.coll(self.place(k))
            if self.R.random() < 0.5:
                c.update_one({"_id": k}, {"$push": {"l": v}}, upsert=True)
                return op
            d = c.find_one_and_update({"_id": k}, {"$push": {"l": v}}, upsert=True)
            return [("r", k, tuple(d["l"]) if d else ()), *op]
        self.single(op, f)

    def exact_read(self):
        k = self.key()

        def f():
            d = self.coll(self.place(k), ReadConcern("linearizable")).find_one({"_id": k}, max_time_ms=5000)
            return [("r", k, tuple(d["l"]) if d else ())]
        self.single([], f)

    def causal(self):
        """In a causal session one sees one's own writes and never goes back in time, whichever member answers."""
        k, v = self.key(), next(self.values)
        rc, wc = ReadConcern("majority"), MAJORITY
        with self.c.start_session(causal_consistency=True) as s:
            t0 = time.time()
            try:
                self.coll(self.place(k), rc, wc).update_one({"_id": k}, {"$push": {"l": v}}, upsert=True, session=s)
                self.log.append(Txn(self.session, t0, time.time(), True, [("a", k, v)], what="single"))
            except PyMongoError:
                self.log.append(Txn(self.session, t0, time.time(), None, [("a", k, v)], what="single"))
                raise
            before = None
            for pref in (ReadPreference.SECONDARY_PREFERRED, ReadPreference.NEAREST, ReadPreference.PRIMARY):
                t0 = time.time()
                d = self.coll(self.place(k), rc, wc, pref).find_one({"_id": k}, session=s, max_time_ms=5000)
                l = tuple(d["l"]) if d else ()
                if v not in l:
                    raise Wrong(f"own confirmed write {v} to {k} missing in a causal read from {pref}: {l[-3:]}")
                if before and l[: len(before)] != before:
                    raise Wrong(f"a later causal read of {k} saw less: {len(before)} then {len(l)} values")
                before = l
                self.log.append(Txn(self.session, t0, time.time(), True, [("r", k, l)], fresh=False, what="stale"))

    def old_snapshot(self):
        """Snapshot reads without a transaction, also from secondaries: all reads of the session see one moment."""
        k = self.key()
        ks = [k - 1, k, k + 1]
        ops, t0 = [], time.time()
        pref = self.R.choice([ReadPreference.PRIMARY, SecondaryPreferred()])
        with self.c.start_session(snapshot=True) as s:
            for x in ks + ks:
                d = self.coll(self.place(x), pref=pref).find_one({"_id": x}, session=s)
                ops.append(("r", x, tuple(d["l"]) if d else ()))
        self.log.append(Txn(self.session, t0, time.time(), True, ops, fresh=False, what="stale"))

    # ---- money: every transaction sees the same total
    def transfer(self):
        R = self.R
        a, b, m, i = *R.sample(range(ACCOUNTS), 2), R.randrange(1, 50), next(self.values)

        def body(s):
            c = self.coll("app.bank", wc=None)
            if R.random() < 0.5:
                x = c.find_one({"_id": a}, session=s)
                c.update_one({"_id": a}, {"$set": {"n": x["n"] - m}}, session=s)
            else:
                c.update_one({"_id": a}, {"$inc": {"n": -m}}, session=s)
            c.update_one({"_id": b}, {"$inc": {"n": m}}, session=s)
            self.coll("other.ledger", wc=None).insert_one({"_id": i, "from": a, "to": b, "m": m}, session=s)
        ok, e = self.transaction(body, R.choice(["snapshot", "majority", "local"]), abort=0.1)
        self.ledger.append((i, ok))
        if e:
            raise e

    def audit(self):
        R, out = self.R, {}

        def body(s):
            c = self.coll("app.bank", wc=None)
            ways = [
                lambda: sum(x["n"] for x in c.find({}, session=s, batch_size=7)),
                lambda: sum(x["n"] for x in c.find({"n": {"$gt": -10**9}}, session=s, batch_size=5).hint([("n", 1)])),
                lambda: next(c.aggregate([{"$group": {"_id": None, "s": {"$sum": "$n"}}}], session=s))["s"]]
            R.shuffle(ways)
            for f in ways[:2]:
                if (got := f()) != ACCOUNTS * MONEY:
                    raise Wrong(f"the accounts add up to {got}, not {ACCOUNTS * MONEY}, inside a transaction")
            per = {x["_id"]: x["n"] for x in c.find({}, session=s)}
            for x in self.coll("other.ledger", wc=None).find({}, session=s):
                per[x["from"]] += x["m"]
                per[x["to"]] -= x["m"]
            if (off := {k: v for k, v in per.items() if v != MONEY}):
                raise Wrong(f"accounts and ledger, two collections, are from different moments: {off}")
        if self.opts["ledger_audit"] or R.random() < 0.1:
            _, e = self.transaction(body)
            if e:
                raise e

    def ticket(self):
        """Tickets move between two collections by delete and insert, or change their number: each exists exactly once."""
        R, wrote = self.R, []
        i = R.randrange(TICKETS)

        def move(s):
            wrote.clear()
            a, b = self.coll("app.here", wc=None), self.coll("app.there", wc=None)
            if R.random() < 0.5:
                a, b = b, a
            d = a.find_one_and_delete({"t": i}, session=s)
            if d:
                wrote.append(d)
                d["moves"] += 1
                if R.random() < 0.3:
                    d["_id"] = f"{i}/{next(self.values)}"
                b.insert_one(d, session=s)

        def look(s):
            x, y = (sorted(d["t"] for d in self.coll(n, wc=None).find({}, session=s, batch_size=11)) for n in ("app.here", "app.there"))
            n = self.coll("app.here", wc=None).count_documents({}, session=s)
            if n != len(x):
                raise Wrong(f"count {n} but {len(x)} found in the same transaction")
            if sorted(x + y) != list(range(TICKETS)):
                raise Wrong(f"tickets missing or doubled inside a transaction: {sorted(collections.Counter(x + y).items() ^ dict.fromkeys(range(TICKETS), 1).items())[:6]}")
        _, e = self.transaction(move if R.random() < 0.7 else look, abort=0.05)
        # as for the lists: nobody else can tell about a transaction that has only read
        if e and (wrote or getattr(e, "code", None) != 50940):
            raise e

    def claim(self):
        """Two inserts under a unique index: at most one owner a seat, and never half of a claim."""
        seat, i = int((time.time() - self.clock) * 3) + self.R.randrange(2), next(self.values)

        def body(s):
            self.coll("app.claims", wc=None).insert_one({"_id": f"note{i}", "for": i}, session=s)
            self.coll("app.seats", wc=None).insert_one({"_id": i, "seat": seat}, session=s)
        ok, e = self.transaction(body)
        self.claims.append((seat, i, ok))
        if e and e.__class__ is not pymongo.errors.DuplicateKeyError and getattr(e, "code", 0) != 11000:
            raise e


def _process(uri, seed, first, threads, stop, clock, opts, until, out):
    import signal
    signal.signal(signal.SIGINT, signal.SIG_IGN)
    ws = [Worker(uri, seed, first + i, stop, clock, opts) for i in range(threads)]
    crashed = []

    def go(w):
        try:
            w.run(until)
        except BaseException as e:
            import traceback
            crashed.append(f"UNEXPECTED client died: {traceback.format_exc()[-700:]}")
            raise SystemExit from e
    ts = [threading.Thread(target=go, args=(w,)) for w in ws]
    [t.start() for t in ts]
    [t.join() for t in ts]
    errors = collections.Counter(crashed)
    count = collections.Counter()
    for w in ws:
        errors += w.errors
        count += w.count
    out.put(([(t.session, t.began, t.ended, t.ok, t.ops, t.fresh, t.what) for w in ws for t in w.log], errors, count, [x for w in ws for x in w.claims], [x for w in ws for x in w.ledger]))


class Load:
    def __init__(self, rs, seed=1, processes=3, threads=5, trouble=True, disk=False, pause=0, turnover=4, without=(), ledger_audit=False, limit=600):
        self.rs, self.seed = rs, seed
        self.opts = dict(trouble=trouble, disk=disk, pause=pause, turnover=turnover, without=tuple(without), ledger_audit=ledger_audit, alone=not hasattr(rs, "name"), routers=hasattr(rs, "routers"))  # a server alone, MongoDB too, flushes for j: true but not for majority
        self.processes, self.threads, self.limit = processes, threads, limit
        self.log, self.errors, self.count, self.claims, self.ledger = [], collections.Counter(), collections.Counter(), [], []
        prepare(rs)

    def start(self):
        ctx = mp.get_context("spawn")  # not fork: other threads may hold locks at this moment
        self.stopper, self.out = ctx.Event(), ctx.Queue()
        self.ps = [ctx.Process(target=_process, args=(self.rs.uri, self.seed, i * self.threads, self.threads, self.stopper, time.time(), self.opts, time.time() + self.limit, self.out), daemon=True) for i in range(self.processes)]
        [p.start() for p in self.ps]
        return self

    def stop(self):
        self.stopper.set()
        for _ in self.ps:
            log, errors, count, claims, ledger = self.out.get(timeout=90)
            self.log += [Txn(*x) for x in log]
            self.errors += errors
            self.count += count
            self.claims += claims
            self.ledger += ledger
        [p.join() for p in self.ps]
        return self


def prepare(rs):
    c = rs.client(w="majority" if hasattr(rs, "name") else 1, journal=True)
    for n in ("app", "other"):
        c.drop_database(n)
    for n in LISTS:
        d, x = n.split(".")
        c[d].create_collection(x)
    if hasattr(rs, "spread"):
        rs.spread(*LISTS, "app.bank", "other.ledger")
    c.app.bank.insert_many([{"_id": i, "n": MONEY} for i in range(ACCOUNTS)])
    c.app.bank.create_index("n")
    if "ledger" not in c.other.list_collection_names():
        c.other.create_collection("ledger")
    c.app.here.insert_many([{"_id": f"{i}/0", "t": i, "moves": 0} for i in range(TICKETS)])
    c.app.create_collection("there")
    for n in ("here", "there"):
        c.app[n].create_index("t", unique=True)
    c.app.seats.create_index("seat", unique=True)
    c.app.create_collection("claims")
    c.close()


OLD = "old snapshots: "


def judge(rs, load, need=1):
    """Everything that must hold once the trouble is over. Returns the problems found."""
    bad = [f"{n} times {e}" for e, n in load.errors.items() if e.startswith(("WRONG", "UNEXPECTED"))][:6]
    if n := load.errors["OLD SNAPSHOT"]:
        bad.append(f"{OLD}{n} reads of a session's snapshot were refused with SnapshotTooOld (239); MongoDB keeps them, also over a restart")
    c = rs.client(readConcernLevel="majority")
    final = {}
    for n in LISTS:
        d, x = n.split(".")
        for doc in c[d][x].find():
            final[doc["_id"]] = doc["l"]
    bad += history.check(load.log, final)
    total = sum(x["n"] for x in c.app.bank.find())
    if total != ACCOUNTS * MONEY:
        bad.append(f"money: {total} in the end, not {ACCOUNTS * MONEY}")
    kept = {x["_id"]: x for x in c.other.ledger.find()}
    per = {x["_id"]: x["n"] for x in c.app.bank.find()}
    for x in kept.values():
        per[x["from"]] += x["m"]
        per[x["to"]] -= x["m"]
    if any(v != MONEY for v in per.values()):
        bad.append(f"money: accounts don't match the ledger: {[(k, v) for k, v in per.items() if v != MONEY][:5]}")
    for i, ok in load.ledger:
        if ok is True and i not in kept or ok is False and i in kept:
            bad.append(f"money: transfer {i} was {'confirmed and is gone' if ok else 'aborted and is there'}")
            break
    tickets = sorted(x["t"] for n in ("here", "there") for x in c.app[n].find())
    if tickets != list(range(TICKETS)):
        bad.append(f"tickets: missing {sorted(set(range(TICKETS)) - set(tickets))}, doubled {[k for k, n in collections.Counter(tickets).items() if n > 1]}")
    seats, notes = {x["_id"]: x["seat"] for x in c.app.seats.find()}, {x["for"] for x in c.app.claims.find()}
    if len(set(seats.values())) != len(seats):
        bad.append("claims: two owners of one seat under a unique index")
    if set(seats) != notes:
        bad.append(f"claims: halves of transactions: {sorted(set(seats) ^ notes)[:5]}")
    for seat, i, ok in load.claims:
        if ok is True and seats.get(i) != seat or ok is False and i in seats:
            bad.append(f"claims: claim {i} was {'confirmed and is gone' if ok else 'refused and is there'}")
            break
    c.close()
    for k in ("lists", "append", "transfer", "ticket"):
        if k not in load.opts["without"] and load.count[k] < need:
            bad.append(f"only {load.count[k]} of '{k}' went through, so this run proves too little")
    for r in getattr(rs, "sets", [rs])[:2]:
        bad += same_everywhere(r)
    return bad


def contents(server):
    """{collection: (documents, hash of all of them in _id order, indexes)} as this member has it."""
    out, c = {}, server.client(document_class=RawBSONDocument, readPreference="secondaryPreferred")
    for d in c.list_database_names():
        if d in ("local", "admin", "config"):
            continue
        for n in sorted(c[d].list_collection_names(filter={"type": "collection"})):
            if n.startswith("system."):
                continue
            h, k = hashlib.sha256(), 0
            for doc in c[d][n].find().sort("_id", 1):
                h.update(doc.raw)
                k += 1
            out[f"{d}.{n}"] = k, h.hexdigest()[:12], tuple(sorted(x["name"] for x in c[d][n].list_indexes()))
    c.close()
    return out


def same_everywhere(rs):
    """All members hold the same bytes, and every index agrees with its documents."""
    bad = []
    data = [s for s in rs.servers if s.up and s.client().admin.command("hello").get("arbiterOnly") is not True]
    all_ = [contents(s) for s in data]
    for s, got in zip(data[1:], all_[1:]):
        if got != all_[0]:
            diff = [(k, all_[0].get(k), got.get(k)) for k in sorted(set(got) | set(all_[0])) if got.get(k) != all_[0].get(k)]
            bad.append(f"members differ, {data[0].name} and {s.name}: {diff[:3]}")
    for s in data:
        c = s.client(readPreference="secondaryPreferred")
        for ns in all_[0]:
            d, n = ns.split(".", 1)
            try:
                v = c[d].command("validate", n, full=True, read_preference=ReadPreference.SECONDARY_PREFERRED)
                if not v["valid"]:
                    bad.append(f"{s.name} says {ns} is damaged: {str(v.get('errors'))[:300]}")
                for ix in c[d][n].list_indexes():
                    if ix["name"] != "_id_" and not ix.get("sparse") and not ix.get("partialFilterExpression"):
                        a = sum(1 for _ in c[d][n].find({}, {"_id": 1}).hint(ix["name"]))
                        if a != all_[0][ns][0]:
                            bad.append(f"{s.name}: index {ns}.{ix['name']} leads to {a} documents of {all_[0][ns][0]}")
            except OperationFailure as e:
                bad.append(f"{s.name}: checking {ns}: {str(e)[:200]}")
        c.close()
    return bad[:6]
