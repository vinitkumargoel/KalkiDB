"""Mistakes undone with `kalkidb restore`: the data must be exactly what it was, whatever went on around the backups."""
import os
import random
import shutil
import subprocess
import threading
import time
from datetime import datetime, timedelta, timezone

from bson import Timestamp, encode
from pymongo import ReadPreference
from pymongo.errors import PyMongoError

from backup import digests
from cluster import Server
from tests import admin, test

ZONE = timezone(timedelta(hours=5, minutes=30))


def restore(cx, backup, changes, before, to):
    r = subprocess.run([cx.binary, "restore", "--backup", backup, "--changes", changes, "--before", before, "--dbpath", to], capture_output=True, text=True, timeout=120)
    return r.returncode, r.stdout + r.stderr


def stamp(ts):
    return f"{ts.time}:{ts.inc}"


def backup(cx, s):
    to = Server(cx.binary)
    os.rmdir(to.dir)
    r = s.raw({"createBackup": 1, "backupDir": to.dir})
    if r["ok"] != 1:
        raise RuntimeError(f"createBackup answers {r}")
    return to.dir


def newest(c):
    return c.local["oplog.rs"].find().sort("$natural", -1).limit(1)[0]


def state(c):
    """Everything there is: collections with their options, indexes and documents byte by byte, and users."""
    out = {"users": sorted(str((u["_id"], u["roles"])) for u in c.admin.command("usersInfo", {"forAllDBs": True})["users"])}
    for d in c.list_database_names():
        if d in ("admin", "local", "config"):
            continue
        for x in c[d].list_collections():
            n = c[d][x["name"]]
            docs = sorted(encode(y) for y in n.find())
            view = x["type"] == "view"
            out[f"{d}.{x['name']}"] = (str(x["options"]), None if view else x["info"]["uuid"], None if view else str(sorted(n.index_information().items())), docs)
    return out


def differs(want, got):
    bad = [f"{k} is {'missing' if k not in got else 'too much'}" for k in want.keys() ^ got.keys()]
    for k in want.keys() & got.keys():
        if want[k] == got[k]:
            continue
        if k == "users":
            bad.append(f"users: {want[k]} became {got[k]}")
        else:
            a, b = want[k], got[k]
            bad.append(f"{k}: options {a[0]} / {b[0]}, same uuid: {a[1] == b[1]}, indexes {a[2]} / {b[2]}, {len(a[3])} documents / {len(b[3])}, {len(set(a[3]) ^ set(b[3]))} differ")
    return bad


class Work:
    """Clients that change everything there is to change, and can be made to stand still for a look."""

    def __init__(self, s, seed, begins=True):
        self.s, self.bad, self.over, self.n = s, [], False, 0
        self.gate, self.busy, self.held = threading.Condition(), 0, False
        if begins:
            self.begin(s.client(), seed)
        self.start(seed)

    @classmethod
    def again(cls, s, seed):
        """Goes on with the data that another one has left."""
        return cls(s, seed, False)

    def begin(self, c, seed):
        c.app.bank.insert_many([{"_id": i, "n": 100} for i in range(20)])
        c.app.bank.create_index([("n", 1)])
        c.app.source.insert_many([{"_id": i, "x": "s" * 700} for i in range(1500)])
        c.app.create_collection("ring", capped=True, size=60000, max=300)
        c.app.create_collection("seq")

    def start(self, seed):
        self.seed = seed
        kinds = [self.count, self.count, self.pay, self.pay, self.update, self.structure, self.out, self.users]
        self.threads = [threading.Thread(target=self.run, args=(f, random.Random(seed * 100 + i), i), daemon=True) for i, f in enumerate(kinds)]
        for t in self.threads:
            t.start()

    def run(self, f, R, who):
        c = self.s.client(retryWrites=True)
        i = 0
        while not self.over:
            with self.gate:
                self.gate.wait_for(lambda: not self.held)
                self.busy += 1
            try:
                f(c, R, who, i)
                self.n += 1
            except PyMongoError as e:
                if not e.has_error_label("TransientTransactionError") and getattr(e, "code", 0) not in (112,):
                    self.bad.append(f"{f.__name__}: {e!r}"[:400])
                    return
            finally:
                with self.gate:
                    self.busy -= 1
                    self.gate.notify_all()
            i += 1

    def count(self, c, R, who, i):
        c.app.seq.insert_one({"_id": f"{self.seed}/{who}/{i}", "w": who, "n": i, "x": "x" * R.randrange(2000)})

    def pay(self, c, R, who, i):
        a, b = R.sample(range(20), 2)
        with c.start_session() as s, s.start_transaction():
            c.app.bank.update_one({"_id": a}, {"$inc": {"n": -1}}, session=s)
            c.app.bank.update_one({"_id": b}, {"$inc": {"n": 1}}, session=s)
            c.app.paid.insert_one({"_id": f"{self.seed}/{who}/{i}", "a": a, "b": b, "x": "t" * R.choice([10, 10, 200000])}, session=s)

    def update(self, c, R, who, i):
        k = R.randrange(60)
        c.app.many.update_one({"_id": k}, {"$set": {f"f{i % 7}": i}, "$push": {"l": {"$each": [i], "$slice": -20}}, "$inc": {"c": 1}}, upsert=True)
        c.app.many.replace_one({"_id": (k + 7) % 60}, {"l": [], "whole": i, "x": os.urandom(R.randrange(30000))}, upsert=True)
        if i % 9 == 0:
            c.app.many.delete_many({"c": {"$gt": 12}})
        c.app.ring.insert_one({"i": i, "x": "r" * R.randrange(500)})

    def structure(self, c, R, who, i):
        n = f"t{i % 4}"
        c.lab[n].drop()
        c.lab[n].insert_many([{"_id": j, "u": j + i} for j in range(30)])
        c.lab[n].create_index("u", unique=True)
        if i % 3 == 0:
            c.lab[n].rename(f"r{i % 4}", dropTarget=True)
        if i % 5 == 0:
            c.lab.command("collMod", c.lab.list_collection_names(filter={"name": {"$regex": "^[rt]"}, "type": "collection"})[0], validator={"u": {"$gte": 0}}, validationLevel="moderate")
        if i % 8 == 0:
            c.drop_database("lab")
            c.lab.create_collection("view", viewOn="t1", pipeline=[{"$match": {"u": {"$gt": 3}}}])

    def out(self, c, R, who, i):
        c.app.source.update_one({"_id": R.randrange(1500)}, {"$set": {"i": i}})
        c.app.source.aggregate([{"$set": {"round": i}}, {"$out": "copy"}])
        time.sleep(R.choice([0, 0.3]))

    def users(self, c, R, who, i):
        try:
            c.app.command("createUser", f"u{i % 3}", pwd="p", roles=["read"])
        except PyMongoError:
            c.app.command("dropUser", f"u{i % 3}")
        time.sleep(0.05)

    def hold(self, look):
        """Runs look() while nothing changes."""
        with self.gate:
            self.held = True
            self.gate.wait_for(lambda: self.busy == 0)
        try:
            return look()
        finally:
            with self.gate:
                self.held = False
                self.gate.notify_all()

    def end(self):
        self.over = True
        for t in self.threads:
            t.join(30)
        return self.bad


def moment(c):
    """What there is now, and two ways to name this moment."""
    last = c.admin.command("replSetGetStatus")["optimes"]["appliedOpTime"]["ts"]  # changes of users are not in the oplog
    time.sleep(0.02)
    now = datetime.now(ZONE)
    time.sleep(0.02)
    return state(c), [stamp(Timestamp(last.time, last.inc + 1)), now.isoformat(timespec="milliseconds")]


@test("Replication")
def restored_to_a_moment(cx):
    """Backups are made while everything changes. Whatever two of them are taken, the data between them comes back exactly, and only that."""
    rs = cx.set(1, net=False, args=["--oplogSize", str(cx.R.choice([400, 800]))])
    s, c, bad = rs.servers[0], rs.servers[0].client(), []
    w = Work(s, cx.seed)
    backups, moments, entries, holes, gaps, end = [backup(cx, s)], [], [], [], 0, time.time() + cx.seconds
    while time.time() < end and not w.bad:
        for _ in range(2):
            time.sleep(cx.R.uniform(0.3, 1))
            moments.append((len(backups), *w.hold(lambda: moment(c))))
            first = w.hold(lambda: c.local["oplog.rs"].find_one({}, {"ts": 1}, sort=[("$natural", 1)]))["ts"]
            holes += [(entries[-1]["ts"], first)] if entries and first > entries[-1]["ts"] else []
            entries += w.hold(lambda: list(c.local["oplog.rs"].find({"ts": {"$gt": entries[-1]["ts"] if entries else Timestamp(0, 0)}}, {"ts": 1, "op": 1, "ns": 1, "o._id": 1, "o.applyOps.op": 1, "o.applyOps.ns": 1, "o.applyOps.o._id": 1})))
        time.sleep(cx.R.uniform(0.1, 0.5))
        backups.append(backup(cx, s))
    bad += w.end()
    s.stop()
    files = [digests(b) for b in backups]
    # at a moment when nothing went on
    for i in cx.R.sample(range(len(moments)), min(5, len(moments))):
        at, want, names = moments[i]
        tries = [(backups[cx.R.randrange(0, at)], cx.R.choice(backups[at:] + [s.dir])), (backups[at - 1], backups[at])]
        name, when = rs.name if i % 2 else None, cx.R.choice(names)
        for old, new in tries:
            found = one(cx, old, new, when, lambda c: differs(want, state(c)), name)
            if not any("there is a gap" in x for x in found) or old == tries[1][0] and new == tries[1][1]:
                break
            gaps += 1  # the oplog is short, and that is what must be said
        bad += found
    # and in the middle of everything
    if holes:
        bad.append(f"the oplog is too short for this test: changes between {holes[0][0]} and {holes[0][1]} are gone")
    for _ in range(4):
        i = cx.R.randrange(1, len(backups))
        begin, stop = (Timestamp(*map(int, moments[2 * i - k][2][0].split(":"))) for k in (2, 1))
        e = cx.R.choice([e for e in entries if begin <= e["ts"] < stop])
        bad += one(cx, backups[i - 1], backups[i], stamp(e["ts"]), lambda c: middle(c, [x for x in entries if x["ts"] < e["ts"]]), rs.name)
    s.start()
    if [digests(b) for b in backups] != files:
        bad.append("a restore changed a backup")
    cx.note.append(f"{len(backups)} backups, {w.n} changes, {len(entries)} oplog entries, {gaps} times the oplog was too short")
    return bad


def middle(c, before):
    bad = []
    if sum(x["n"] for x in c.app.bank.find()) != 2000:
        bad.append(f"half a transaction: {sum(x['n'] for x in c.app.bank.find())} in the bank")
    ids = lambda ns: {o["o"]["_id"] for x in before for o in x["o"].get("applyOps", [x]) if o["op"] == "i" and o["ns"] == ns}
    for n in "seq", "paid":
        want, got = ids("app." + n), {x["_id"] for x in c.app[n].find({}, {"_id": 1})}
        if want != got:
            bad.append(f"{n}: {len(want - got)} documents are missing, {len(got - want)} were written later")
    return bad


def one(cx, old, new, before, check, name):
    to = Server(cx.binary, ["--replSet", name] if name else [])
    code, said = restore(cx, old, new, before, to.dir)
    if code:
        return [f"restore before {before} fails: {said}"]
    if [f for f in os.listdir(to.dir) if not f.endswith(".seg") and f not in ("list", "catalog", "replset")]:
        return [f"the new directory holds {os.listdir(to.dir)}"]
    to.start()
    if name:
        r = to.raw({"replSetInitiate": {"_id": name, "members": [{"_id": 0, "host": to.address}]}})
        until = time.time() + 20
        while not to.raw({"hello": 1})["isWritablePrimary"] and time.time() < until:
            time.sleep(0.05)
        if r["ok"] != 1 or time.time() > until:
            return [f"the restored data makes no new set: {r}, {to.raw({'hello': 1})}"]
        time.sleep(0.5)  # what an $out left behind goes now
    c = to.client()
    bad = check(c)
    bad += [f"{d}.{n} is damaged" for d in ("app", "lab") for n in c[d].list_collection_names(filter={"type": "collection"}) if not n.startswith("system.") and not c[d].command("validate", n, full=True)["valid"]]
    c.after.c.insert_one({"_id": 1})
    if name and c.after.c.count_documents({}) != 1:
        bad.append("a write after the restore is lost")
    to.kill()
    to.start()
    if to.client().after.c.count_documents({}) != 1:
        bad.append("a write after the restore is lost by a restart")
    to.kill()
    shutil.rmtree(to.dir)
    return [f"before {before}: {b}\n{said}" for b in bad]


@test("Replication")
def a_dropped_collection_comes_back(cx):
    """What the documentation says: find the mistake in the oplog, back up, restore, look, begin a new set and add a member to it."""
    rs = cx.set(3, net=False)
    c, bad = rs.client(w="majority"), []
    c.shop.orders.insert_many([{"_id": i} for i in range(1000)])
    for s in rs.servers[1:]:  # so that terms are not at their beginning
        admin(s, "replSetStepUp")
        rs.wait_healthy()
    old = backup(cx, rs.secondaries()[0])
    c.shop.orders.insert_many([{"_id": i} for i in range(1000, 1500)])
    c.shop.orders.delete_many({"_id": {"$lt": 10}})
    c.shop.orders.drop()
    c.shop.orders.insert_one({"_id": "too late"})
    rs.wait_healthy()
    p = rs.primary()
    drop = p.client().local["oplog.rs"].find_one({"op": "c", "o.drop": "orders"})
    new = backup(cx, p)
    to = Server(cx.binary, rs.args)
    code, said = restore(cx, old, new, stamp(drop["ts"]), to.dir)
    if code or 'shop { drop: "orders" }' not in said or "WARNING" in said:
        return [f"restore answers {code}: {said}"]
    other = Server(cx.binary, rs.args).start()
    to.start()
    term = p.raw({"replSetGetStatus": 1})["term"]
    r = to.raw({"replSetInitiate": {"_id": rs.name, "members": [{"_id": 0, "host": to.address}, {"_id": 1, "host": other.address}], "settings": rs.settings}})
    until = time.time() + 40
    while {x.raw({"replSetGetStatus": 1}).get("myState") for x in (to, other)} != {1, 2} and time.time() < until:
        time.sleep(0.1)
    for x in to, other:
        got = [d["_id"] for d in x.client().get_database("shop", read_preference=ReadPreference.SECONDARY_PREFERRED).orders.find().sort("_id", 1)]
        if got != list(range(10, 1500)):
            bad.append(f"{len(got)} documents came back, {got[:2]} to {got[-2:]}; initiating said {r}")
        if x.raw({"replSetGetStatus": 1})["term"] <= term:
            bad.append(f"the new set is in term {x.raw({'replSetGetStatus': 1})['term']}, the old one in {term}")
    for x in to, other:
        x.kill()
    return bad


@test("Replication")
def restores_refused(cx):
    """What cannot be right must be said, and must leave nothing behind."""
    rs = cx.set(1, net=False)
    s, bad = rs.servers[0], []
    c = s.client()
    c.app.c.insert_many([{"_id": i} for i in range(100)])
    first = backup(cx, s)
    c.app.c.insert_one({"_id": "between"})
    ts = newest(c)["ts"]
    second = backup(cx, s)
    base = os.path.dirname(first)
    empty, alone = cx.set(1, net=False).servers[0], cx.alone().servers[0]
    empty.client().app.c.insert_one({})
    alone.client().app.c.insert_one({})
    stranger, plain = backup(cx, empty), backup(cx, alone)
    os.makedirs(f"{base}/full/x")
    os.makedirs(f"{base}/cut/restoring")
    os.makedirs(f"{base}/nothing")
    shutil.copytree(second, f"{base}/torn")
    seg = f"{base}/torn/00000.seg"
    with open(seg, "r+b") as f:
        f.seek(os.path.getsize(seg) // 2)
        f.write(b"damage")
    at, long_ago = stamp(ts), "2020-01-01T00:00:00Z"
    asks = {
        "a running server": (first, s.dir, at, "a server is using"), "backups swapped": (second, first, "2099-01-01T00:00:00Z", "names the older one"), "too new": (second, second, at, "too new"),
        "long ago": (first, second, long_ago, "too new"), "another server": (first, stranger, at, "does not go on from"), "no oplog": (plain, second, at, "no operation log"), "changes without an oplog": (first, plain, at, "no operation log"),
        "no backup": (f"{base}/nothing", second, at, "is no backup"), "no changes": (first, f"{base}/nothing", at, "is no backup"), "no zone": (first, second, "2099-01-01T00:00:00", "zone"),
        "damaged changes": (first, f"{base}/torn", at, "damaged"), "damaged backup": (f"{base}/torn", second, at, "damaged"),
    }
    before = {d: digests(d) for d in (first, second, stranger, plain, f"{base}/torn")}
    for name, (old, new, when, why) in asks.items():
        code, said = restore(cx, old, new, when, f"{base}/result")
        if code == 0 or why not in said or os.path.exists(f"{base}/result"):
            bad.append(f"{name}: code {code}, {said}")
    for to, why in (f"{base}/full", "not empty"), (f"{base}/cut", "cut short"), (first, "not empty"), (f"{base}/no/parent", "No such"):
        code, said = restore(cx, first, second, at, to)
        if code == 0 or why not in said:
            bad.append(f"to {to}: code {code}, {said}")
    if {d: digests(d) for d in before} != before:
        bad.append("a refused restore changed a backup")
    # more than there is: it is done, and said
    code, said = restore(cx, first, second, "2099-01-01T00:00:00Z", f"{base}/nothing")
    if code or "WARNING" not in said:
        bad.append(f"beyond the end: code {code}, {said}")
    return bad
