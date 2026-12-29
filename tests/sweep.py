"""Makes every system call on the database directory fail in turn and checks that nothing confirmed is lost.
A short workload runs once to see which calls it makes, such as the first fsync of a segment or the third rename of a new catalog. Then it runs
again for each of them: once with only that call failing, once with all later ones of its kind failing too, as on a disk that stays full. After
an error the server may refuse or stop with a message. What it confirmed must be there, now and after a restart; what it refused must not.
usage: sweep.py <server binary> <sweep.so> <first port> [scenario]...
  new      a directory that doesn't exist yet
  reopen   one whose server was killed in the middle of a write
  set      a replica set of one member, whose log also holds the changes to collections, and transactions
  resume   the same, killed in the middle of a write
env JOBS: servers at a time (default: 3 per core)   ONLY: one failure, as it is printed, such as "fsync directory:3:5:1"
Build the server with --features tiny-segments, so that the workload fills segments and gets them cleaned."""
import collections, concurrent.futures as cf, errno, os, shutil, signal, subprocess, sys, tempfile, threading, time
import pymongo
from pymongo.errors import AutoReconnect, NetworkTimeout, OperationFailure, PyMongoError

exe, so, first_port = os.path.abspath(sys.argv[1]), os.path.abspath(sys.argv[2]), int(sys.argv[3])
SCENARIOS = {"new": (False, False), "reopen": (False, True), "set": (True, False), "resume": (True, True)}   # in a set? on what a kill left?
chosen = sys.argv[4:] or list(SCENARIOS)
JOBS, ONLY = int(os.environ.get("JOBS", 3 * (os.cpu_count() or 1))), os.environ.get("ONLY")
root = tempfile.mkdtemp(prefix="sweep", dir="/dev/shm" if os.access("/dev/shm", os.W_OK) and shutil.disk_usage("/dev/shm").free > 2 << 30 else None)
FOREVER = 10**9
BIG = 300_000
running = set()

class Wrong(Exception):
    """The server broke a promise."""

class Server:
    """One server and a client, on a directory of its own. `fail`: what to give sweep.so."""
    def __init__(self, home, port, in_set, fail=None, seen=None):
        self.home, self.port, self.in_set, self.logfile = home, port, in_set, home + "/log"
        self.at = os.path.getsize(self.logfile) if os.path.exists(self.logfile) else 0
        env = {**os.environ, "LD_PRELOAD": so, "SWEEP_DIR": home + "/data"} if fail or seen else dict(os.environ)
        if fail: env["SWEEP"] = fail
        if seen: env["SWEEP_SEEN"] = seen
        more = ["--replSet", "rs", "--oplogSize", "1"] if in_set else []
        with open(self.logfile, "ab") as log:
            self.p = subprocess.Popen([exe, "--port", str(port), "--dbpath", home + "/data", "--dashboard", "off", "--threads", "2", *more], stdout=log, stderr=log, env=env); running.add(self.p)
        self.c = self.connect()
        try: self.up = self.wait()
        except Wrong: self.p.kill(); self.p.wait(); running.discard(self.p); raise
        self.c.close(); self.c = self.connect()   # the first one may still take a member of a set for a single server
    def connect(self): return pymongo.MongoClient("127.0.0.1", self.port, directConnection=True, retryWrites=False, retryReads=False, serverSelectionTimeoutMS=500, socketTimeoutMS=20000)
    def wait(self):
        """Waits until it takes writes. False: it stopped instead."""
        end = time.time() + 30
        while time.time() < end:
            try:
                hello = self.c.admin.command("hello")
                if hello.get("isWritablePrimary"): return True
                if self.in_set and not hello.get("setName"):
                    self.c.admin.command("replSetInitiate", {"_id": "rs", "members": [{"_id": 0, "host": f"127.0.0.1:{self.port}"}]})
            except OperationFailure: pass   # it could not write down what the set is, or has just been told
            except PyMongoError:
                if self.p.poll() is not None: return False
            time.sleep(.01)
        if self.in_set and self.failed(): return False   # without its settings it never becomes primary
        raise Wrong("does not take writes after 30 seconds")
    def said(self):
        with open(self.logfile, errors="replace") as f: f.seek(self.at); return f.read()
    def failed(self): return "sweep.so:" in self.said()
    def stop(self, how=signal.SIGTERM):
        """Ends it, and checks that it gave a reason if it ended by itself."""
        self.c.close()
        if self.p.poll() is None: self.p.send_signal(how)
        try: code = self.p.wait(30)
        except subprocess.TimeoutExpired: self.p.kill(); self.p.wait(); raise Wrong("does not stop when told to") from None
        running.discard(self.p); text = self.said(); own = [l for l in text.splitlines() if not l.startswith("sweep.so:")]
        if "panicked" in text: raise Wrong("a thread panicked")
        if code == -how or code == 0: return
        if code not in (1, -signal.SIGABRT): raise Wrong(f"ended with code {code}")
        if not any(w in l for l in own for w in ("fatal", "rror", "ailed", "cannot", "another server")): raise Wrong(f"ended with code {code} and gave no reason")
    def state(self):
        """Everything in it: for each collection its documents by _id, and its indexes."""
        out = {}
        for name in self.c.db.list_collection_names():
            docs = {d["_id"]: d for d in self.c.db[name].find()}
            indexes = {k: bool(v.get("unique")) for k, v in self.c.db[name].index_information().items() if k != "_id_"}
            out[name] = docs, indexes
        return out
    def validate(self):
        for name in self.c.db.list_collection_names():
            v = self.c.db.command("validate", name, full=True)
            if not v["valid"]: raise Wrong(f"validate finds {name} damaged: {v.get('errors')}")

# ---- the workload: each step gives the command and what it does to the state ----

def steps(in_set, again):
    """`again` tells the second time, on the same data, from the first."""
    t = "z" if again else "a"
    def put(name, *docs):
        def effect(s): old = s.get(name, ({}, {})); s[name] = ({**old[0], **{d["_id"]: d for d in docs}}, old[1])
        return effect
    def index(name, field, unique=False):
        def effect(s): old = s.get(name, ({}, {})); s[name] = (old[0], {**old[1], field + "_1": unique})
        return effect
    def without(name, gone):
        def effect(s): old = s.get(name, ({}, {})); s[name] = ({i: d for i, d in old[0].items() if i not in gone}, old[1])
        return effect
    def drop(name):
        def effect(s): s.pop(name, None)
        return effect
    def move(a, b):
        def effect(s):
            if a in s: s[b] = s.pop(a)
        return effect
    insert = lambda name, *docs: (f"insert into {name}", lambda c: c.db[name].insert_many(docs) if len(docs) > 1 else c.db[name].with_options(write_concern=pymongo.WriteConcern(j=True)).insert_one(docs[0]), put(name, *docs))
    small = lambda i, u=None: {"_id": f"{t}{i}", "k": i, "u": u or f"{t}{i}"}
    big = lambda i: {"_id": f"{t}big{i}", "u": f"{t}big{i}", "s": f"{i}" * BIG}
    yield insert("a", small(1))
    yield insert("a", small(2), small(3), small(4))
    yield "index a.k", lambda c: c.db.a.create_index("k"), index("a", "k")
    yield "unique index a.u", lambda c: c.db.a.create_index("u", unique=True), index("a", "u", True)
    yield insert("a", small(5, f"{t}1"))   # taken, unless there is no such index
    for i in range(5): yield insert("a", big(i))
    yield "update", lambda c: c.db.a.update_one({"_id": f"{t}2"}, {"$set": {"k": 200}}), lambda s: put("a", {**small(2), "k": 200})(s) if f"{t}2" in s.get("a", ({}, {}))[0] else None
    yield "sort on disk", lambda c: sort(c), lambda s: None
    yield "delete many", lambda c: c.db.a.delete_many({"_id": {"$in": [f"{t}big{i}" for i in range(4)] + [f"{t}3"]}}), without("a", {f"{t}big{i}" for i in range(4)} | {f"{t}3"})
    yield "compact", lambda c: c.db.command("compact", "a", force=True), lambda s: None
    yield insert("b", small(1))
    yield "rename b to c", lambda c: c.db.b.rename("c", dropTarget=True), move("b", "c")
    yield insert("c", small(2))
    yield "drop c", lambda c: c.db.c.drop(), drop("c")
    yield insert("c", small(3))
    yield "drop index a.k", lambda c: c.db.a.drop_index("k_1"), lambda s: s["a"][1].pop("k_1", None) if "a" in s else None
    if in_set:
        def both(c):
            with c.start_session() as x, x.start_transaction():
                c.db.a.insert_one(small(6), session=x); c.db.c.insert_one(small(6), session=x)
        yield "transaction", both, lambda s: (put("a", small(6))(s), put("c", small(6))(s))
    for i in range(5, 9): yield insert("d", big(i))
    yield "drop d", lambda c: c.db.d.drop(), drop("d")
    yield "compact", lambda c: c.db.command("compact", "a", force=True), lambda s: None
    yield insert("a", small(7))
    yield insert("a", small(8))
def sort(c):
    got = [d["_id"] for d in c.db.a.aggregate([{"$sort": {"s": 1, "_id": 1}}], allowDiskUse=True)]
    want = [d["_id"] for d in sorted(c.db.a.find(), key=lambda d: (d.get("s", ""), d["_id"]))]
    if got != want: raise Wrong(f"a sort gave {got}, not {want}")

def copy(s): return {n: (dict(d), dict(i)) for n, (d, i) in s.items()}
def differs(got, *allowed):
    """What of a state is in none of the allowed ones, or None. Steps with several parts may have got half way.
    An empty collection is as good as none: an insert that was refused may have made it."""
    for name in sorted({n for s in (got, *allowed) for n in s}):
        views = [s.get(name, ({}, {})) for s in allowed]; docs, indexes = got.get(name, ({}, {}))
        for i in sorted({*docs, *(i for v in views for i in v[0])}):
            if all(docs.get(i) != v[0].get(i) for v in views): return f"{name} {i!r} " + ("is missing" if i not in docs else "should not be there" if all(i not in v[0] for v in views) else "has the wrong content")
        for i in sorted({*indexes, *(i for v in views for i in v[1])}):
            if all(indexes.get(i) != v[1].get(i) for v in views): return f"index {i} of {name} " + ("is missing" if i not in indexes else "should not be there")
    return None
def duplicate(s, s2):
    """Does the step take a value that a unique index has already?"""
    docs, indexes = s2.get("a", ({}, {}))
    return indexes.get("u_1") and len({d["u"] for d in docs.values()}) < len(docs)

def work(server, state, again, single):
    """Runs the workload and gives the states that a restart may find: one, or two if the last step had no answer."""
    refused = None
    for name, run, effect in steps(server.in_set, again):
        after = copy(state); effect(after)
        clash = duplicate(state, after)
        try: run(server.c)
        except NetworkTimeout: raise Wrong(f"no answer to: {name}") from None
        except AutoReconnect: return [state, after]
        except (OperationFailure, pymongo.errors.InvalidOperation) as e:
            if getattr(e, "code", 0) == 11000 or isinstance(e, pymongo.errors.BulkWriteError) and "E11000" in str(e.details):
                if clash or name == "unique index a.u" and len({d["u"] for d in state["a"][0].values()}) < len(state["a"][0]): continue
                raise Wrong(f"{name}: refused as a duplicate, which it isn't: {e}") from None
            if not server.failed(): raise Wrong(f"{name}: refused before anything failed: {e}") from None
            refused = name
            try: got = server.state()
            except AutoReconnect: return [state, after]
            many = name == "delete many" or name.startswith("insert")   # MongoDB lets these stop half way
            wrong = differs(got, state, after) if many else differs(got, state)
            if wrong: raise Wrong(f"{name}: refused, but {wrong}") from None
            state = got
        else:
            if clash: raise Wrong(f"{name}: a duplicate was taken")
            refused = None; state = after
    if refused and single: raise Wrong(f"still refuses writes after one failed call: {refused}")
    try: got = server.state()
    except AutoReconnect: return [state]
    if wrong := differs(got, state): raise Wrong(f"before the restart: {wrong}")
    return [state]

def tear(data):
    """Leaves what a kill leaves: half a record at the end of the newest segment, a segment that was not begun and half a catalog."""
    segments = [f"{data}/{f}" for f in os.listdir(data) if f.endswith(".seg")]
    def number(f):
        with open(f, "rb") as h: return int.from_bytes(h.read(16)[8:], "little")
    with open(max(segments, key=number), "r+b") as f:
        end = len(f.read().rstrip(b"\0")) + 15 & ~7; f.seek(end); f.write(b"\x99" * 100)
    open(f"{data}/00099.seg", "wb").close()
    with open(f"{data}/catalog.new", "wb") as f: f.write(b"half")

bases = {}
def prepare(name, port):
    """The directory that a scenario starts with, and what is in it. Each port has its own, because a set knows its members by their ports."""
    home = f"{root}/{name}-{port}"; os.mkdir(home); s = Server(home, port, SCENARIOS[name][0])
    if not s.up: raise SystemExit("the server does not start:\n" + s.said())
    states = work(s, {}, False, True)
    if len(states) != 1: raise SystemExit("the server stopped:\n" + s.said())
    s.stop(signal.SIGKILL); tear(home + "/data"); bases[name, port] = home, states[0]

ports, turn = [], threading.Lock()
def attempt(name, fail=None, seen=None):
    """One run of the workload. Gives (did the call fail?, what is wrong or None, what the server did, its log)."""
    in_set, killed = SCENARIOS[name]
    home = tempfile.mkdtemp(prefix=name, dir=root); state = {}; s = None; did = "went on"
    with turn: port = ports.pop()
    try:
        if killed: shutil.copytree(bases[name, port][0] + "/data", home + "/data"); state = copy(bases[name, port][1])
        try:
            s = Server(home, port, in_set, fail, seen)
            states = work(s, state, killed, bool(fail) and fail.endswith(":1")) if s.up else [state]
            s.stop(); hit = s.failed()   # what is saved at the end can fail too
            if s.p.returncode: did = "stopped"
            s = Server(home, port, in_set)
            if not s.up: raise Wrong("does not start again")
            if wrong := differs(s.state(), *states): raise Wrong(f"after a restart: {wrong}")
            s.validate(); s.stop(signal.SIGKILL); wrong = None
        except (Wrong, PyMongoError) as e: wrong = str(e) if isinstance(e, Wrong) else f"{type(e).__name__}: {e}"; hit = True
        with open(home + "/log", errors="replace") as f: return hit, wrong, did, f.read()
    finally:
        if s and s.p.poll() is None: s.p.kill(); s.p.wait(); running.discard(s.p)
        shutil.rmtree(home, ignore_errors=True)
        with turn: ports.append(port)

def errors(call):
    """The error of a call that fails once, and of one that goes on failing."""
    if call == "mmap": return errno.ENOMEM, errno.ENOMEM
    if call in ("open", "opendir"): return errno.EMFILE, errno.EIO
    return errno.EIO, errno.ENOSPC if call in ("write", "pwrite", "fallocate", "create", "tmpfile", "mkdir", "link") else errno.EIO

def sweep(name, pool):
    seen = f"{root}/{name}-seen"; _, wrong, _, log = attempt(name, seen=seen)
    if wrong: print(f"{name}: wrong before anything failed: {wrong}\n{log}"); return 1
    with open(seen) as f: calls = collections.Counter(f.read().splitlines())
    done, results, waiting = collections.Counter(), collections.Counter(), {}
    def ask(call, which):
        for many, e in zip((1, FOREVER), errors(call.split()[0])): waiting[pool.submit(attempt, name, f"{call}:{which}:{e}:{many}")] = call, which, e, many
    for call, n in sorted(calls.items()):
        for which in range(n): ask(call, which)
    kinds = collections.Counter()   # of what went wrong: the log is shown for the first of each
    tries = 5
    while waiting:
        for f in cf.wait(waiting, return_when=cf.FIRST_COMPLETED).done:
            call, which, e, many = waiting.pop(f); hit, wrong, did, log = f.result()
            if wrong:
                kinds[wrong] += 1
                print(f'{name}: WRONG with ONLY="{call}:{which}:{e}:{many}": {wrong}' + ("" if kinds[wrong] > 1 else "\n    " + "\n    ".join(log.splitlines()[-12:])), flush=True)
            if hit: done[call] += 1; results[did] += 1
            # the order of background work varies, so some runs make a call or two more than the first did
            if hit and many == 1 and which >= calls[call] - 1: calls[call] = which + 2; ask(call, which + 1)
        # nor does background work get as far in each run: what never came up gets a few more tries
        if not waiting and tries and (missed := [c for c in calls if not done[c]]): tries -= 1; [ask(c, 0) for c in missed]
    if missed := [c for c in calls if not done[c]]: kinds[f"these calls never failed: {', '.join(missed)}"] += 1
    bad = kinds.total()
    for wrong, n in kinds.most_common(): print(f"{name}: {n} times: {wrong}")
    print(f"{name}: {'OK' if not bad else f'{bad} WRONG'}, {sum(done.values())} failures of {len(done)} kinds of calls; the server {', '.join(f'{k} {n} times' for k, n in sorted(results.items()))}")
    print("    " + ", ".join(f"{c} {n}" for c, n in sorted(done.items())), flush=True)
    return bad

begin = time.time(); bad = 0
try:
    ports += range(first_port, first_port + (1 if ONLY else JOBS))
    with cf.ThreadPoolExecutor(JOBS) as pool:
        for name in chosen:
            if SCENARIOS[name][1]: list(pool.map(prepare, [name] * len(ports), ports))
    if ONLY:
        for name in chosen:
            hit, wrong, did, log = attempt(name, ONLY); bad += bool(wrong)
            print(f"{name}: {wrong or ('OK, the server ' + did if hit else 'that call was never made')}\n{log}")
    else:
        with cf.ThreadPoolExecutor(JOBS) as pool: bad = sum(sweep(name, pool) for name in chosen)
finally:
    for p in running: p.kill(); p.wait()
    shutil.rmtree(root, ignore_errors=True)
print(f"{time.time() - begin:.0f} seconds")
sys.exit(bool(bad))
