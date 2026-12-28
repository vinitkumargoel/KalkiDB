#!/usr/bin/env python3
"""Collections come, change and go on a disk whose flushes are slow, while other clients work. Once a client has the answer to a
change, every other client must see it; a transaction that makes a collection is seen whole or not at all; a right that was
taken is gone everywhere; and clients of other collections do not wait for the disk.
An index that is finished while others change the catalog must reach the other members of a set too.
usage: catalog.py <server binary> <fail.so> <port> [seconds] [seed]      (fail.so: see fail.c; the next port is used too)"""
import os, random, shutil, signal, socket, subprocess, sys, tempfile, threading, time
import pymongo
from pymongo.errors import OperationFailure, PyMongoError
from pymongo.read_concern import ReadConcern
from pymongo.write_concern import WriteConcern

binary, shim, port = sys.argv[1], os.path.abspath(sys.argv[2]), int(sys.argv[3])
secs, seed = float(sys.argv[4]) if len(sys.argv) > 4 else 20, int(sys.argv[5]) if len(sys.argv) > 5 else 1
bad, done, lock = [], {}, threading.Lock()
def check(ok, what, info=""):
    with lock:
        done[what] = done.get(what, 0) + 1
        if not ok: bad.append(what); print(f"FAILED: {what}: {str(info)[:300]}", flush=True)

class Server:
    def __init__(self, slow, *flags):
        self.dir = tempfile.mkdtemp(prefix="catalog"); self.member = "--replSet" in flags
        self.p = subprocess.Popen([binary, "--port", str(port), "--dbpath", self.dir, "--dashboard", "off", *flags], stdout=subprocess.DEVNULL, stderr=open(self.dir + ".log", "w"), env={**os.environ, "LD_PRELOAD": shim, "SLOW": str(slow)})
        while True:
            try: socket.create_connection(("127.0.0.1", port), 1).close(); break
            except OSError:
                if self.p.poll() is not None: sys.exit("does not start: " + open(self.dir + ".log").read()[-500:])
                time.sleep(.05)
        if self.member:
            self.client().admin.command("replSetInitiate", {"_id": "rs", "members": [{"_id": 0, "host": f"127.0.0.1:{port}"}]})
            while not self.client().admin.command("hello").get("isWritablePrimary"): time.sleep(.05)
    def client(self, **o): return pymongo.MongoClient("127.0.0.1", port, directConnection=True, retryWrites=False, retryReads=False, socketTimeoutMS=60000, **o)
    def end(self):
        check(self.p.poll() is None, "the server lives", open(self.dir + ".log").read()[-500:]); self.p.send_signal(signal.SIGTERM); self.p.wait(60)
        shutil.rmtree(self.dir); os.unlink(self.dir + ".log")

def together(*work):
    """Runs all until the first few seconds are over; an exception in one of them is a failure."""
    end = time.time() + secs
    def run(f):
        try:
            while time.time() < end and len(bad) < 5: f()
        except Exception as e: check(False, "no errors", f"{f.__name__}: {e!r}")
    ts = [threading.Thread(target=run, args=(f,)) for f in work]; [t.start() for t in ts]; [t.join() for t in ts]

def actor(s, k):
    """One client changes its own collections, and others look right after each answer. `have`: name -> what is in it."""
    R, have, n = random.Random(f"{seed} {k}"), {}, [0]
    me, others = s.client().t, [s.client().t for _ in range(3)]
    names = [f"a{k}_{i}" for i in range(4)]
    def look(why):
        for name in R.sample(names, 2) + [why[1]]:
            d = R.choice(others)
            got = sorted(x["v"] for x in d[name].find())
            check(got == have.get(name, []), "the newest state is seen by all", f"{why}: {name} holds {got} and not {have.get(name)}")
        name = why[1]; d = R.choice(others)
        check((name in d.list_collection_names()) == (name in have), "it is listed as it is", why)
    def step():
        n[0] += 1; v, name, other = n[0], R.choice(names), R.choice(names); there = name in have
        what = R.choice(["fill", "fill", "drop", "remake", "rename", "index", "rule", "cap", "transaction"])
        if what == "fill": R.choice(others)[name].insert_one({"v": v}); have.setdefault(name, []).append(v)
        elif what == "drop": me[name].drop(); have.pop(name, 0)
        elif what == "remake":
            me[name].drop(); me.create_collection(name); have[name] = []
            look((what, name)); R.choice(others)[name].insert_one({"v": v}); have[name].append(v)
        elif what == "rename" and there and name != other: me[name].rename(other, dropTarget=True); have[other] = have.pop(name); look((what, other))
        elif what == "index" and there:
            me[name].create_index("v", unique=True); d = R.choice(others)
            if have[name]:
                try: d[name].insert_one({"v": have[name][0]}); check(False, "a new unique index holds for all", name)
                except OperationFailure as e: check(e.code == 11000, "a new unique index holds for all", e)
            me[name].drop_index("v_1")
        elif what == "rule" and there:
            me.command("collMod", name, validator={"v": {"$lt": 0}})
            try: R.choice(others)[name].insert_one({"v": v}); check(False, "a new validator holds for all", name)
            except OperationFailure as e: check(e.code == 121, "a new validator holds for all", e)
            me.command("collMod", name, validator={}); R.choice(others)[name].insert_one({"v": v}); have[name].append(v)
        elif what == "cap" and there: me.command("convertToCapped", name, size=1 << 20)
        elif what == "transaction" and s.member and not there:
            with me.client.start_session() as x:
                x.start_transaction(); me[name].insert_one({"v": v}, session=x); x.commit_transaction()
            have[name] = [v]
        look((what, name))
    return step

def whole(s):
    """Transactions each make a collection and count it in another one. Who reads both at one time must find them agree."""
    c, n = s.client(), [0]; c.t.made.insert_one({"_id": 0, "n": 0})
    def make():
        with c.start_session() as x:
            x.start_transaction(write_concern=WriteConcern(w=1)); c.t[f"m{n[0]}"].insert_one({"_id": 1}, session=x); c.t.made.update_one({"_id": 0}, {"$inc": {"n": 1}}, session=x); x.commit_transaction()
        n[0] += 1; time.sleep(.01)
    def reader(first):
        c = s.client(); R = random.Random(first)
        def read():
            with c.start_session() as x:
                x.start_transaction(read_concern=ReadConcern("snapshot")); at = n[0] + R.randrange(2)
                try:
                    count = lambda: c.t.made.find_one({"_id": 0}, session=x)["n"]
                    there = lambda: c.t[f"m{at}"].find_one({}, session=x) is not None
                    a, b = (there(), count()) if first else (lambda k: (there(), k))(count())
                except OperationFailure as e: check(e.has_error_label("TransientTransactionError"), "transactions fail only for good reasons", e); return
                finally:
                    if x.in_transaction: x.abort_transaction()
                check(a == (b > at), "a transaction is seen whole", f"collection {at} {'is' if a else 'is not'} there, and {b} are counted")
        return read
    return [make, reader(True), reader(False)]

def rights(s, root):
    """A role is given and taken; the connection of its user, which stays the same, may and may not at once."""
    root.admin.command("createRole", "own", privileges=[], roles=[]); root.admin.command("createUser", "u", pwd="p", roles=["own"])
    root.t.secret.insert_one({}); u = s.client(username="u", password="p", maxPoolSize=1); may = [False]
    def change():
        may[0] = not may[0]; p = [{"resource": {"db": "t", "collection": "secret"}, "actions": ["find"]}]
        root.admin.command("grantPrivilegesToRole" if may[0] else "revokePrivilegesFromRole", "own", privileges=p)
        for _ in range(3):
            try: u.t.secret.find_one(); got = True
            except OperationFailure as e: got = e.code != 13
            check(got == may[0], "a change of rights holds at once", f"it was {'given' if may[0] else 'taken'}")
    return change

def churn(s, c, k):
    n = [0]
    def go(): c.t[f"churn{k}"].drop() if n[0] % 2 else c.t.create_collection(f"churn{k}"); n[0] += 1
    return go

def members():
    """Indexes are finished while other clients make and drop collections. The other member must be told of each index. With 500
    collections, because the more there are the longer a change of the catalog takes."""
    s = Server(0, "--replSet", "rs"); other = tempfile.mkdtemp(prefix="catalog"); c = s.client(); n = 500
    q = subprocess.Popen([binary, "--port", str(port + 1), "--dbpath", other, "--dashboard", "off", "--replSet", "rs"], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    try:
        for i in range(0, n, 250):
            with c.start_session() as x:
                x.start_transaction()
                for j in range(i, i + 250): c.t[f"i{j}"].create_indexes([pymongo.IndexModel(f"f{k}") for k in range(10)], session=x)
                x.commit_transaction()
        conf = c.admin.command("replSetGetConfig")["config"]; conf["version"] += 1
        conf["members"].append({"_id": 1, "host": f"127.0.0.1:{port + 1}", "priority": 0, "votes": 0}); c.admin.command("replSetReconfig", conf)
        copy = pymongo.MongoClient("127.0.0.1", port + 1, directConnection=True, readPreference="secondaryPreferred", serverSelectionTimeoutMS=60000)
        while copy.admin.command("replSetGetStatus")["myState"] != 2: time.sleep(.1)
        def build(k):
            d, i = s.client().t, [0]
            def go(): d[f"i{(i[0] * 7 + k) % n}"].create_index(f"g{k}_{i[0]}"); i[0] += 1
            return go
        together(*(build(k) for k in range(3)), *(churn(s, s.client(), k) for k in range(3)))
        c.t.get_collection("last", write_concern=WriteConcern(w=2, wtimeout=60000)).insert_one({})
        names = lambda c, j: {x["name"] for x in c.t[f"i{j}"].list_indexes()}
        for j in range(n): check(names(c, j) == names(copy, j), "every index is on both members", f"i{j}: {names(c, j) ^ names(copy, j)}")
    finally:
        q.terminate(); q.wait(60); shutil.rmtree(other)
    s.end()

for member in (False, True):
    s = Server(3, *(["--replSet", "rs"] if member else []))
    together(*(actor(s, k) for k in range(4)), *(churn(s, s.client(), k) for k in range(2)), *(whole(s) if member else [])); s.end()
# others must not wait: each flush takes 100 ms, and there is always one under way
s = Server(100, "--auth"); s.client().admin.command("createUser", "root", pwd="p", roles=["root"]); root = lambda: s.client(username="root", password="p")
c = root(); [c.t[f"o{i}"].insert_one({"_id": 1, "n": 0}) for i in range(20)]; took = []
def other(k):
    c, i = root(), [k]
    def go():
        t = time.time(); d = c.t[f"o{i[0] % 20}"]; d.with_options(write_concern=WriteConcern(w=1)).update_one({"_id": 1}, {"$inc": {"n": 1}}); d.find_one({"_id": 1}); took.append(time.time() - t); i[0] += 1; time.sleep(.01)
    return go
together(churn(s, root(), 0), *(other(k) for k in range(4))); took.sort()
check(took[len(took) // 2] < .05, "others do not wait for the disk", f"a write and a read took {took[len(took) // 2] * 1000:.0f} ms in the median"); s.end()
s = Server(3, "--auth"); s.client().admin.command("createUser", "root", pwd="p", roles=["root"]); together(rights(s, root()), churn(s, root(), 0)); s.end()
members()
print("; ".join(f"{k}: {n}" for k, n in done.items()) + f"; seed {seed}, {len(bad)} failed"); sys.exit(bool(bad))
