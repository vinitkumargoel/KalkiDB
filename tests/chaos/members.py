"""Tests in which the set itself changes, or in which it matters which member answers."""
import collections, os, random, re, shutil, subprocess, sys, threading, time
from bson import Int64
from pymongo.errors import OperationFailure, PyMongoError
from pymongo.write_concern import WriteConcern
import load
from cluster import Far, Lost, Server, Wire, key_file
from load import TROUBLE
from tests import admin, test

SECONDARY = {"$readPreference": {"mode": "secondaryPreferred"}}


def reconfig(rs, change, tries=80):
    """Changes the configuration the way an administrator does: read it, change it, send it to the primary, again if somebody was faster."""
    err = None
    for _ in range(tries):
        try:
            p = rs.primary()
            cfg = admin(p, "replSetGetConfig")["config"]
            if change(cfg) is False:
                return False
            cfg["version"] += 1
            admin(p, "replSetReconfig", cfg, maxTimeMS=10000)
            return True
        except (PyMongoError, RuntimeError) as e:
            err = e
            time.sleep(0.3)
    raise err


@test("Replication")
def members_come_and_go(cx):
    """Members are added, removed, promoted and killed under load, the primary too. Two are always fresh or stale strangers."""
    return come_and_go(cx)


@test("Replication")
def members_come_and_go_with_a_key_file(cx):
    """The same, and everybody signs in."""
    return come_and_go(cx, args=["--keyFile", key_file()])


def come_and_go(cx, **o):
    rs, R, done = cx.set(3, net=False, **o), cx.R, collections.Counter()
    spare, ids = [], iter(range(10, 10**6))

    def add(rs):
        s = spare.pop() if spare else Server(rs.binary, rs.args, name=f"spare{next(ids)}").start()
        i = next(ids)
        reconfig(rs, lambda c: False if any(m["host"] == s.address for m in c["members"]) else c["members"].append({"_id": i, "host": s.address, "priority": 0, "votes": 0}))
        rs.servers.append(s)
        done["added"] += 1

    def promote(rs):
        def change(c):
            weak = [m for m in c["members"] if not m["votes"]]
            if not weak:
                return False
            weak[0].update(votes=1, priority=R.choice([1, 2, 3]))
        if reconfig(rs, change):
            done["promoted"] += 1

    def remove(rs):
        c = admin(rs.primary(), "replSetGetConfig")["config"]
        voters = [m for m in c["members"] if m["votes"]]
        out = R.choice(c["members"] if len(voters) > 3 else [m for m in c["members"] if not m["votes"]] or [None])
        if not out:
            return
        s = next(s for s in rs.servers if s.address == out["host"])
        if rs.primary() is s:  # it can't remove itself, so it steps down first
            try:
                admin(s, "replSetStepDown", 20, secondaryCatchUpPeriodSecs=5)
            except PyMongoError:
                pass
        if not reconfig(rs, lambda c: False if rs.primary() is s else c.update(members=[m for m in c["members"] if m["host"] != s.address])):
            return
        rs.servers.remove(s)
        done["removed"] += 1
        end = time.time() + 15
        while time.time() < end:
            h = s.stranger({"hello": 1})
            if not h["isWritablePrimary"] and not h.get("secondary"):
                break
            time.sleep(0.1)
        else:
            bad.append(f"a removed member still says {h.get('setName')} primary={h['isWritablePrimary']} secondary={h.get('secondary')} 15 s later")
        if R.random() < 0.5:  # comes back later with what it had, or empty
            s.stop()
            shutil.rmtree(s.dir)
            os.mkdir(s.dir)
            s.start()
        spare.append(s)

    def die(rs):
        s = R.choice(rs.servers)
        s.kill()
        time.sleep(R.choice([0, 1, 2.5]))
        s.start()
        done["killed"] += 1
    bad = []

    def trouble(rs):
        kinds = [(add, len(rs.servers) < 6), (promote, done["added"] > done["promoted"]), (remove, len(rs.servers) > 3), (die, done["added"])]
        R.choice([f for f, now in kinds if now])(rs)
    bad += cx.storm(rs, trouble, watch=3, every=(0, 0.7))
    cx.note.append(str(dict(done)))
    if cx.seconds >= 20 and min(done[k] for k in ("added", "promoted", "removed", "killed")) < 1:
        bad.append(f"too little happened: {dict(done)}")
    return bad


@test("Replication")
def a_new_set_is_killed_at_once(cx):
    """Before anything is in it. Every member must start again, and the set must work."""
    bad = []
    for n, how in (1, "kill"), (1, "stop"), (3, "kill"), (3, "stop"):
        rs = cx.set(n, net=False)
        time.sleep(cx.R.random())
        for s in rs.servers:
            getattr(s, how)()
        try:
            rs.heal()
            rs.wait_healthy()
            rs.client(w="majority").app.c.insert_one({})
        except (RuntimeError, PyMongoError) as e:
            bad.append(f"{n} members, {how}: {str(e)[-300:]}")
        for s in rs.servers:
            s.kill()
        cx.open.remove(rs)
    return bad


@test("Replication")
def failovers_while_members_copy(cx):
    """Two members without a vote are emptied again and again; whoever they copy from dies or steps down, among large transactions."""
    rs, R = cx.set(5, net=False, members=[{}, {}, {}, {"priority": 0, "votes": 0}, {"priority": 0, "votes": 0}]), cx.R
    c = rs.client(w=1)
    c.bulk.ballast.insert_many([{"_id": i, "p": "y" * 1000, "a": i % 97} for i in range(40000)])
    c.bulk.ballast.create_index("a")
    c.bulk.ballast.create_index([("p", 1), ("a", -1)])

    def trouble(rs):
        s = R.choice(rs.servers[3:])
        s.kill()
        shutil.rmtree(s.dir)
        os.mkdir(s.dir)
        s.start()
        for _ in range(R.randrange(1, 3)):
            time.sleep(R.uniform(0, 1))
            p = rs.primary()
            k = R.random()
            try:
                if k < 0.4:
                    p.kill()
                    p.start(wait=False)
                elif k < 0.8:
                    admin(p, "replSetStepDown", 3, force=True)
                else:  # one transaction that the copy sees half of
                    with c.start_session() as x, x.start_transaction():
                        c.bulk.ballast.update_many({"a": R.randrange(97)}, {"$inc": {"n": 1}}, session=x)
                        time.sleep(R.random())
                        c.bulk.ballast.delete_many({"_id": {"$gte": R.randrange(40000), "$lt": 40000}, "a": R.randrange(97)}, session=x)
            except PyMongoError:
                pass
        for s in rs.servers[:3]:
            s.wait_up()
    return cx.storm(rs, trouble, watch=3, every=(1, 4), pause=0.005)


def apart(rs, trip):
    """Moves the members of a set away from each other. Returns the address of each."""
    far = {s: Far(s, trip) for s in rs.servers}
    for s in rs.servers:
        for x in rs.servers:
            if x is not s:
                rs.net.link(s, far[x])
    reconfig(rs, lambda c: [m.update(host=next(f.address for s, f in far.items() if s.address == m["host"])) for m in c["members"]] and None)
    rs.wait_healthy()
    return far


COPIED = 150  # small collections, each of which takes a new member a round trip


class Busy:
    """A set of n members with many small collections and a larger one, writers that change all of them in every way, and new members that copy it from afar."""

    def __init__(self, cx, n=1, trip=0.01, writers=4, args=(), pad=0, ballast=6000):
        self.cx, self.rs, self.bad, self.done, self.stop = cx, cx.set(n, args=list(args)), [], collections.Counter(), threading.Event()
        self.far, self.pad = {}, pad
        c = self.rs.client(w="majority")
        for i in range(COPIED):
            c.many[f"c{i}"].insert_many([{"_id": k, "n": 0} for k in range(20)])
        c.many.c0.create_index("n")
        c.many.big.insert_many([{"_id": i, "n": 0, "p": "x" * 1000} for i in range(ballast)])
        self.ballast = ballast
        if trip:
            self.far = apart(self.rs, trip)
        self.threads = [threading.Thread(target=self.write, args=(k,), daemon=True) for k in range(writers)]
        [t.start() for t in self.threads]

    def write(self, k):
        r, at, c = random.Random(self.cx.seed * 100 + k), None, None
        while not self.stop.is_set():
            try:
                if not at or not at.up or r.random() < 0.002:
                    at = self.rs.primary(5)
                    c = at.client(serverSelectionTimeoutMS=2000, socketTimeoutMS=10000)
                self.one(c, r)
            except (PyMongoError, RuntimeError) as e:
                self.done["refused"] += 1
                d = getattr(e, "details", None) or {}
                code = [*d.get("writeErrors", []), *d.get("writeConcernErrors", []), {"code": getattr(e, "code", None)}][0]["code"]
                if code not in {None, 11000, 26, 48, *TROUBLE}:  # (a collection may be gone, or somebody else has made it)
                    self.bad.append(f"a write: {e!r}"[:300])
                    return
                if code not in (112, 11000, 26, 48):
                    at = None
                    time.sleep(0.02)
            time.sleep(0.001)

    def one(self, c, r):
        some = lambda: c.many[f"c{r.randrange(COPIED)}"] if r.random() < 0.8 else c.many.big
        id_ = lambda x: r.randrange(self.ballast if x.name == "big" else 20)
        x, new, z = some(), c.fresh[f"n{r.randrange(9)}"], r.random()
        if z < 0.45:
            kind = "updates"
            x.update_one({"_id": id_(x)}, {"$inc": {"n": 1}, "$set": {"q": "z" * self.pad}}, upsert=True)
        elif z < 0.6:
            kind = "deletes"
            x.delete_one({"_id": id_(x)})
        elif z < 0.75:
            kind = "inserts"
            x.insert_one({"n": r.random(), "p": "y" * self.pad})
        elif z < 0.9:
            kind = "transactions"
            with c.start_session() as s, s.start_transaction():
                for _ in range(3):
                    y = some()
                    y.update_one({"_id": id_(y)}, {"$inc": {"n": 1}}, upsert=True, session=s)
                y.delete_one({"_id": id_(y)}, session=s)
        elif z < 0.96:
            kind = "in new collections"
            new.insert_many([{"n": i} for i in range(5)])
        elif z < 0.98:
            kind = "dropped"
            new.drop()
        elif z < 0.99:
            kind = "dropped and made again"
            x = c.many[f"c{r.randrange(1, 20)}"]
            x.drop()
            x.insert_many([{"_id": i, "n": -1} for i in range(20)])
        else:
            kind = "renamed"
            new.rename(f"n{(int(new.name[1:]) + 1) % 9}", dropTarget=True)
        self.done[kind] += 1

    def join(self, crawls=False, again=None):
        """Adds an empty member, or empties one again, and returns it once it copies. One that crawls stands still most of the time, until its `crawl` is killed."""
        s, i = again or Server(self.rs.binary, self.rs.args, name=f"new{len(self.rs.servers)}-{self.cx.seed}"), len(self.rs.servers)
        if again:
            s.kill()
            shutil.rmtree(s.dir)
            os.mkdir(s.dir)
            os.truncate(s.log, 0)
        self.rs.net.join([*self.rs.servers, *([] if again else [s])])
        s.start()
        if crawls:  # by a process of its own, as threads here may leave it running for long
            s.crawl = subprocess.Popen([sys.executable, "-c", f"import os, time\nwhile True: os.kill({s.process.pid}, 19); time.sleep(0.15); os.kill({s.process.pid}, 18); time.sleep(0.0003)"])
        if not again:
            reconfig(self.rs, lambda c: c["members"].append({"_id": i, "host": s.address, "priority": 0, "votes": 0}))
            self.rs.servers.append(s)
        end = time.time() + 30
        while not re.search("copying everything from .*\n", s.tail(9000)) and time.time() < end and not os.path.isdir(self.rs.binary):
            time.sleep(0.002)
        return s

    def said(self, s, what):
        with open(s.log, "rb") as f:
            return f.read().count(what.encode())

    def copied(self, s, seconds=90):
        end = time.time() + seconds
        while not self.said(s, "starting over: copied"):
            if time.time() > end:
                self.bad.append(f"no copy after {seconds} s: {s.tail(400)}")
                break
            time.sleep(0.01)

    def judge(self, least=("updates", "deletes", "inserts", "transactions", "in new collections", "dropped", "dropped and made again", "renamed")):
        from load import same_everywhere
        time.sleep(0.5)  # what comes after the copy arrives as well
        self.stop.set()
        [t.join(30) for t in self.threads]
        self.rs.wait_healthy()
        self.cx.note.append(str(dict(self.done)))
        few = [k for k in least if self.threads and not self.done[k]]
        return self.bad[:5] + ([f"too little happened: no {few}"] if few else []) + same_everywhere(self.rs)


@test("Replication")
def first_copy_of_many_collections(cx):
    """New members copy many small collections from afar while everything changes. They must have all of it in the end, and ask for the log now and then, not after each collection."""
    b, real = Busy(cx), os.path.isdir(cx.binary)
    head = b.far[b.rs.servers[0]]
    for n in range(2):
        before, t = head.asked, time.time()
        s = b.join()
        if real:
            continue
        b.copied(s)
        asked, took = head.asked - before, time.time() - t
        cx.note.append(f"copied in {took:.1f} s with {asked} questions")
        if not n and asked > COPIED * 1.3 + took * 20:  # (the second may copy from the first; heartbeats count too)
            b.bad.append(f"{asked} questions for {COPIED} collections")
        b.rs.wait_healthy(lag=5)
    return b.judge()


@test("Replication")
def first_copy_whose_source_is_killed(cx):
    """The only member that has the data is killed again and again while a new one copies from it. What that has got by then must not stay."""
    b, real = Busy(cx), os.path.isdir(cx.binary)
    head = b.rs.servers[0]
    s, hit = b.join(), 0
    for i in range(3):
        time.sleep(cx.R.uniform(0, 1.2))
        hit += not real and not b.said(s, "starting over: copied")
        began, end = b.said(s, "copying everything from"), time.time() + 10
        head.kill()
        time.sleep(cx.R.choice([0, 0.3]))
        head.start()
        while not real and b.said(s, "copying everything from") == began and not b.said(s, "starting over: copied") and time.time() < end:
            time.sleep(0.01)
    if not real:
        b.copied(s)
        cx.note.append(f"{hit} kills during the copy, begun {b.said(s, 'copying everything from')} times")
        if not hit:
            b.bad.append("no kill came during the copy")
    return b.judge()


@test("Replication")
def first_copy_while_the_log_rolls_over(cx):
    """The log is so small that it moves on past the place where a new member's copy began. (Only a build with --features tiny-segments has a log that small.)"""
    real = os.path.isdir(cx.binary)
    b = Busy(cx, args=["--oplogSize", "990" if real else "1"], trip=0.03, pad=20000)
    head = b.rs.servers[0]
    log = head.client().local["oplog.rs"]
    end = lambda way: log.find_one(sort=[("$natural", way)])["ts"]
    mark, passed, s = end(-1), 0, b.join()
    while not real and not b.said(s, "starting over: copied") and len(b.bad) < 4:
        if end(1) > mark and not b.said(s, "starting over: copied"):
            mark, passed = end(-1), passed + 1
        time.sleep(0.01)
    cx.note.append(f"{passed} times the log had nothing left from before, and the copy began {b.said(s, 'copying everything from')} times")
    small = any(f.endswith(".seg") and os.path.getsize(f"{head.dir}/{f}") <= 1 << 20 for f in os.listdir(head.dir))
    if small and not passed:
        b.bad.append("the log did not roll over during the copy")
    return b.judge()


@test("Replication")
def first_copy_whose_source_steps_down(cx):
    """The primary that a new member copies from gives its place away."""
    return source_goes(cx, False)


@test("Replication")
def first_copy_whose_source_rolls_back(cx):
    """The primary that a new member copies from is cut off from the others, and undoes what it has written since. The copy must not keep any of that."""
    return source_goes(cx, True)


def source_goes(cx, back):
    if os.path.isdir(cx.binary):
        cx.note.append("only our log tells how far a copy is")
        return []
    b, s = Busy(cx, n=3, trip=0, writers=3), None
    rs = b.rs
    for turn in range(10):
        s = b.join(crawls=True, again=s)
        p = next(x for x in rs.servers if b.said(s, f"copying everything from {x.address}"))
        during = lambda: b.said(s, "copying everything from") == 1 and not b.said(s, "starting over: ")
        try:
            if rs.primary() is not p:
                admin(p, "replSetStepUp")
            time.sleep(cx.R.uniform(0, 0.3))
            if rs.primary() is not p or not during():
                continue
            if not back:
                admin(p, "replSetStepDown", 3, force=True)
                hit = during()
            else:
                gone = b.said(p, "undoing changes after")
                rs.net.split([p, s], [x for x in rs.servers[:3] if x is not p])
                c, n, end = p.client(w=1), 0, time.time() + cx.R.uniform(0.1, 0.6)
                while time.time() < end:
                    c.many[f"c{n % COPIED}"].update_one({"_id": n % 20}, {"$set": {"lost": True}}, upsert=True)
                    c.many.lost.insert_one({"turn": turn, "n": n})
                    n += 1
                s.crawl.kill()
                s.crawl.wait()
                s.pause()  # in the middle of its copy, with some of what is to go (one that is done by then loses documents when it goes back: not solved yet)
                time.sleep(0.1)
                hit = during()
                rs.primary(among=[x for x in rs.servers[:3] if x is not p])
                rs.net.heal()
                end = time.time() + 20
                while b.said(p, "undoing changes after") == gone and time.time() < end:
                    time.sleep(0.02)
                hit = hit and b.said(p, "undoing changes after") > gone
        except PyMongoError as e:
            cx.note.append(f"again: {str(e)[:100]}")
            continue
        finally:
            rs.net.heal()
            s.crawl.kill()
            s.crawl.wait()
            s.resume()
        if hit:
            break
    else:
        b.bad.append("it never happened during the copy")
    cx.note.append(f"turn {turn + 1}")
    rs.wait_healthy(lag=5)
    cx.note.append(f"the copy began {b.said(s, 'copying everything from')} times")
    if rs.client().many.lost.count_documents({}):
        b.bad.append("what was to be undone is still there")
    return b.judge()


@test("Replication")
def a_copy_of_what_is_undone(cx):
    """A new member copies from a primary that is cut off, and finishes. When that one's writes are undone, the member must not keep
    them, nor lose anything else of its copy."""
    return undone(cx, True)


@test("Replication")
def a_copy_begun_behind_what_is_undone(cx):
    """The same, and the copy begins behind the first of these writes: the member has no place in common with the others."""
    return undone(cx, False)


def undone(cx, early):
    if os.path.isdir(cx.binary):
        cx.note.append("MongoDB's member stays in ROLLBACK for good, and somebody has to empty it")
        return []
    bad = []
    rs = cx.set(3)
    c = rs.client(w="majority")
    c.app.a.insert_many([{"_id": i, "p": "x" * 1000} for i in range(40000)])
    c.app.b.insert_many([{"_id": i, "p": "x" * 1000} for i in range(20000)])
    p = rs.wait_healthy()
    s = Server(rs.binary, rs.args, name=f"new{early}-{cx.seed}").start()
    rs.net.join([*rs.servers, s])
    others = [x for x in rs.servers if x is not p]

    def said(what, seconds):
        end = time.time() + seconds
        while time.time() < end:
            with open(s.log, "rb") as f:
                if what in f.read():
                    return True
            time.sleep(0.001)
        return False
    rs.net.split([s], others)  # so that it copies from the primary
    if not early:
        s.pause()
    reconfig(rs, lambda cfg: cfg["members"].append({"_id": 3, "host": s.address, "priority": 0, "votes": 0}))
    rs.servers.append(s)
    if early:
        if not said(b"copying everything from", 20):
            bad.append(f"no copy began: {s.tail(400)}")
        s.pause()
    rs.net.split([p], others)
    lone = p.client(w=1, socketTimeoutMS=3000)
    lone.app.a.update_many({"_id": {"$lt": 3000}}, {"$set": {"undone": 1}})
    lone.app.b.delete_many({"_id": {"$lt": 3000}})
    lone.app.undone.insert_many([{"_id": i} for i in range(3000)])
    s.resume()
    if not said(b"starting over: copied", 30):
        bad.append(f"the copy did not end: {s.tail(400)}")
    q = rs.primary(among=others)
    q.client(w="majority").app.kept.insert_one({"_id": 1})
    time.sleep(1)
    rs.net.heal()
    rs.wait_healthy()
    n = {x: s.raw({"count": x, **SECONDARY}, "app")["n"] for x in ("a", "b", "undone", "kept")}
    if n != {"a": 40000, "b": 20000, "undone": 0, "kept": 1}:
        bad.append(f"the new member has {n}")
    bad += load.same_everywhere(rs)
    if not said(b"making way for another copy", 0.1):
        bad.append("nothing had to be copied again, so this tested nothing")
    return bad


@test("Replication")
def write_concerns_along_a_chain(cx):
    """Each member copies from the one before. A confirmed w: n, tag set or mode must be true at that moment, also when a link of the chain is gone."""
    where = [{"dc": "a", "disk": "x"}, {"dc": "a", "disk": "y"}, {"dc": "b", "disk": "x"}, {"dc": "b", "disk": "y"}, {"dc": "c", "disk": "x"}]
    rs, R = cx.set(5, net=False, members=[{"tags": t, "priority": 5 if i == 0 else 0} for i, t in enumerate(where)], settings={"getLastErrorModes": {"twoPlaces": {"dc": 2}, "allPlaces": {"dc": 3}, "both": {"dc": 2, "disk": 2}}}), cx.R
    bad, count, lock, stop = [], collections.Counter(), threading.Lock(), threading.Event()
    head = rs.servers[0]
    while rs.primary() is not head:
        time.sleep(0.2)
    reconfig(rs, lambda c: c["settings"].update(electionTimeoutMillis=60000))  # the primary stays the primary when most others are frozen
    rs.client(w=5).app.c.insert_one({"_id": "first"})

    def link():
        for a, b in zip(rs.servers, rs.servers[1:]):
            try:
                admin(b, "replSetSyncFrom", a.address)
            except PyMongoError:
                pass
    link()
    holds = {  # what the members that have the write must be
        **{n: (lambda have, n=n: len(have) >= n) for n in (1, 2, 3, 4, 5)}, "majority": lambda have: len(have) >= 3,
        "twoPlaces": lambda have: len({where[i]["dc"] for i in have}) >= 2, "allPlaces": lambda have: len({where[i]["dc"] for i in have}) == 3,
        "both": lambda have: len({where[i]["dc"] for i in have}) >= 2 and len({where[i]["disk"] for i in have}) >= 2,
    }

    def writer(k):
        r, n = random.Random(cx.seed * 100 + k), 0
        while not stop.is_set():
            n += 1
            w, id_ = r.choice(list(holds)), f"{k}/{n}"
            try:
                a = head.raw({"insert": "c", "documents": [{"_id": id_}], "writeConcern": {"w": w, "wtimeout": 1500}}, "app")
                ok = a.get("ok") and not a.get("writeErrors")
                late = a.get("writeConcernError")
                if not ok or late and late["code"] != 64:
                    raise RuntimeError(str(a)[:300])
                if late:
                    with lock:
                        count["timed out"] += 1
                    continue
                have = []
                for i, s in enumerate(rs.servers):
                    if s in stopped:
                        have.append(i)  # can't be asked now; it may have it
                        continue
                    f = s.raw({"find": "c", "filter": {"_id": id_}, "readConcern": {"level": "local"}, **SECONDARY}, "app")
                    if f.get("ok") and f["cursor"]["firstBatch"]:
                        have.append(i)
                with lock:
                    count[f"w: {w}"] += 1
                    if not holds[w](have):
                        bad.append(f"w: {w} was confirmed and only members {have} have the write")
            except (Lost, OSError):
                with lock:
                    count["lost"] += 1
            except Exception as e:
                with lock:
                    bad.append(repr(e)[:300])
                return
    stopped = set()
    ts = [threading.Thread(target=writer, args=(k,), daemon=True) for k in range(8)]
    [t.start() for t in ts]
    end = time.time() + cx.seconds
    while time.time() < end:
        time.sleep(R.uniform(0.3, 1.2))
        s = R.choice(rs.servers[1:])
        stopped.add(s)
        s.pause()
        time.sleep(R.choice([0.2, 1, 3]))
        s.resume()
        time.sleep(0.3)
        stopped.discard(s)
        link()
    stop.set()
    [t.join(30) for t in ts]
    # with three of five frozen, what needs them must not be confirmed, and what doesn't must be
    for s in rs.servers[2:]:
        s.pause()
    for w, fine in (1, True), (2, True), (3, False), ("majority", False), ("twoPlaces", False), ("both", False):
        a = head.raw({"insert": "c", "documents": [{"_id": f"few/{w}"}], "writeConcern": {"w": w, "wtimeout": 8000 if fine else 700}}, "app")
        if not a.get("ok") or bool(a.get("writeConcernError")) == fine:
            bad.append(f"three of five are frozen and w: {w} says {a.get('writeConcernError', 'done')}")
    for s in rs.servers[2:]:
        s.resume()
    rs.wait_healthy()
    for w, want in ("nowhere", 79), ({"dc": 4}, None), (6, 100):
        a = head.raw({"insert": "c", "documents": [{"_id": f"bad/{w}"}], "writeConcern": {"w": w, "wtimeout": 700}}, "app")
        cx.note.append(f"{w}: {(a.get('writeConcernError') or a).get('code')}")
        if want and (a.get("writeConcernError") or a).get("code") != want:
            bad.append(f"w: {w} says {str(a)[:200]}, MongoDB {want}")
    rs.wait_healthy()
    import load
    cx.note.append(str(dict(count)))
    if min(count[f"w: {w}"] for w in holds) < 5:
        bad.append(f"too little went through: {dict(count)}")
    return bad[:8] + load.same_everywhere(rs)


@test("Sessions with causal consistency")
def reads_on_secondaries_after_a_given_time(cx):
    """afterClusterTime on a member that lags: it waits or runs out of time, and is never old. The same atClusterTime shows the same on every member."""
    rs, R = cx.set(3), cx.R
    bad, count, lock, stop = [], collections.Counter(), threading.Lock(), threading.Event()
    c = rs.client(w="majority")
    c.app.bank.insert_many([{"_id": i, "n": 100} for i in range(20)])
    c.app.seen.insert_many([{"_id": k, "n": 0} for k in range(6)])
    rs.wait_healthy()

    def mover():
        k = rs.client(w="majority")
        r = random.Random(cx.seed)
        while not stop.is_set():
            a, b = r.sample(range(20), 2)
            try:
                with k.start_session() as s, s.start_transaction():
                    k.app.bank.update_one({"_id": a}, {"$inc": {"n": -1}}, session=s)
                    k.app.bank.update_one({"_id": b}, {"$inc": {"n": 1}}, session=s)
            except PyMongoError:
                time.sleep(0.05)

    def reader(k):
        r, n = random.Random(cx.seed * 50 + k), 0
        while not stop.is_set():
            try:
                w = rs.primary().raw({"update": "seen", "updates": [{"q": {"_id": k}, "u": {"$inc": {"n": 1}}}], "writeConcern": {"w": "majority", "wtimeout": 3000}}, "app")
                if not w.get("ok") or w.get("writeConcernError") or w.get("n") != 1:
                    now = rs.client(w="majority", readConcernLevel="linearizable").app.seen.find_one({"_id": k}, max_time_ms=20000)
                    n = now["n"] if now else n
                    continue
                n += 1
                t, gossip = w["operationTime"], {"$clusterTime": w["$clusterTime"]}
                order = r.sample(rs.servers, 3)
                for level in r.sample(["local", "majority"], 2):
                    a = order[0].raw({"find": "seen", "filter": {"_id": k}, "readConcern": {"level": level, "afterClusterTime": t}, "maxTimeMS": 400, **gossip, **SECONDARY}, "app")
                    with lock:
                        count["after: " + ("read" if a.get("ok") else str(a.get("code")))] += 1
                        if a.get("ok") and [d["n"] for d in a["cursor"]["firstBatch"]] != [n]:
                            bad.append(f"{level} after {t} on {order[0].name} saw {[d['n'] for d in a['cursor']['firstBatch']]}, not [{n}]")
                        elif not a.get("ok") and a["code"] not in (50, 13436, 13435, 189, 91, 11600, 11602, 10107, 134):
                            bad.append(f"after {t}: {str(a)[:200]}")
                answers = []
                for s in order:
                    a = s.raw({"aggregate": "bank", "pipeline": [{"$sort": {"_id": 1}}, {"$group": {"_id": None, "all": {"$push": "$n"}}}], "cursor": {}, "readConcern": {"level": "snapshot", "atClusterTime": t}, "maxTimeMS": 400, **gossip, **SECONDARY}, "app")
                    if a.get("ok"):
                        answers.append((s.name, a["cursor"]["firstBatch"][0]["all"]))
                with lock:
                    count["at: members that answered"] += len(answers)
                    if any(sum(x) != 2000 for _, x in answers) or len({str(x) for _, x in answers}) > 1:
                        bad.append(f"at {t}: {answers}")
                if len(bad) > 5:
                    return
            except (Lost, OSError, PyMongoError, RuntimeError):
                time.sleep(0.05)
            except Exception as e:   # the thread would only print it, and the other readers would do enough without it
                bad.append(f"a reader stopped: {type(e).__name__}: {e}"[:400])
                return
    ts = [threading.Thread(target=mover, daemon=True)] + [threading.Thread(target=reader, args=(k,), daemon=True) for k in range(6)]
    [t.start() for t in ts]
    end = time.time() + cx.seconds
    while time.time() < end:  # one of them falls behind, in a way that it still answers clients
        time.sleep(R.uniform(0.5, 1.5))
        s = R.choice(rs.servers)
        rs.net.split([s], [x for x in rs.servers if x is not s])
        time.sleep(R.choice([0.5, 1, 3]))
        rs.net.heal()
    stop.set()
    [t.join(40) for t in ts]
    # a time that nobody has reached yet
    p = rs.primary()
    h = p.raw({"ping": 1})
    a = p.raw({"find": "seen", "filter": {}, "readConcern": {"afterClusterTime": type(h["operationTime"])(h["operationTime"].time + 1000, 1)}, "maxTimeMS": 300}, "app")
    if a.get("ok") or a.get("code") != 72:
        bad.append(f"a time far ahead that no server told us: {str(a)[:200]}, MongoDB refuses with 72")
    rs.wait_healthy()
    cx.note.append(str(dict(count)))
    if count["after: read"] < 20 or count["at: members that answered"] < 20:
        bad.append(f"too little went through: {dict(count)}")
    return bad[:8]


@test("Replication")
def a_secondary_starts_again_during_an_out(cx):
    """The collection that $out is filling at the primary must not be lost on a member that is killed meanwhile."""
    rs, bad, n, end = cx.set(3, net=False), [], 0, time.time() + cx.seconds
    c = rs.client(w="majority")
    c.a.source.insert_many([{"_id": i, "x": "y" * 300} for i in range(40000)])
    s = rs.secondaries()[0]
    while time.time() < end and not bad:
        n += 1
        t = threading.Thread(target=lambda: c.a.source.aggregate([{"$set": {"n": n}}, {"$out": "copy"}]))
        t.start()
        time.sleep(cx.R.uniform(0.02, 0.3))
        s.kill()
        s.start()
        t.join()
        rs.wait_healthy()
        got = s.raw({"count": "copy", "query": {"n": n}, **SECONDARY}, "a")["n"]
        if got != 40000:
            bad.append(f"round {n}: the secondary has {got} of 40000 documents")
    cx.note.append(f"{n} rounds")
    return bad


@test("Replication")
def a_moment_shows_nothing_undone(cx):
    """A primary that is cut off holds a write that is undone later. A read at a moment that the new primary chose must not show it."""
    rs, bad, seen, n, end = cx.set(3), [], collections.Counter(), 0, time.time() + cx.seconds
    while (time.time() < end or n < 3) and not bad:
        n += 1
        old, c = rs.wait_healthy(), f"c{n}"
        rest = [s for s in rs.servers if s is not old]
        old.raw({"insert": c, "documents": [{"_id": "sure"}], "writeConcern": {"w": "majority"}}, "app")
        old.raw({"find": c, "readConcern": {"level": "snapshot"}}, "app")
        time.sleep(0.4)  # every member remembers old versions from here on
        rs.net.split([old], rest)
        old.raw({"insert": c, "documents": [{"_id": "undone"}], "writeConcern": {"w": 1}}, "app")
        # it goes on writing until it notices, so that its own time passes the moment asked for
        i = 0
        while old.raw({"insert": c, "documents": [{"_id": i}], "writeConcern": {"w": 1}}, "app").get("ok"):
            i += 1
        new = rs.primary(among=rest)
        new.raw({"insert": c, "documents": [{"_id": "new"}], "writeConcern": {"w": "majority"}}, "app")
        t = new.raw({"find": c, "readConcern": {"level": "snapshot"}}, "app")["cursor"]["atClusterTime"]
        a = old.raw({"find": c, "filter": {"_id": "undone"}, "readConcern": {"level": "snapshot", "atClusterTime": t}, "maxTimeMS": 1500, **SECONDARY}, "app")
        seen["answered" if a.get("ok") else a.get("code")] += 1
        if a.get("ok") and a["cursor"]["firstBatch"]:
            bad.append(f"round {n}: the old primary showed at {t} a write that is undone later")
        rs.net.heal()
    cx.note.append(f"{n} rounds: {dict(seen)}")
    return bad


@test("Replication")
def two_who_stand_at_the_same_moment(cx):
    """The primary is cut off, and the other two, far from each other, stand at once and vote for themselves. They must not go on like that."""
    rs, bad = cx.set(3), []
    far = apart(rs, 0.1)
    for turn in range(3):
        old = rs.wait_healthy()
        rest = [s for s in rs.servers if s is not old]
        time.sleep(1)  # until both know the new primary's configuration: nobody votes for one with an older one
        for s in rest:
            s.raw({"replSetFreeze": 60})
        rs.net.split([old], [far[s] for s in rest])
        rs.net.split(rest, [far[old]])
        time.sleep(2.5)  # until both have done without a primary for longer than they are patient
        term, start = max(s.raw({"replSetGetStatus": 1})["term"] for s in rest), time.time()
        ts = [threading.Thread(target=s.raw, args=({"replSetFreeze": 0},)) for s in rest]
        [t.start() for t in ts]
        try:
            new = rs.primary(15, among=rest)
            cx.note.append(f"{time.time() - start:.1f} s, {new.raw({'replSetGetStatus': 1})['term'] - term} terms")
        except RuntimeError as e:
            bad.append(f"turn {turn}: {e}")
        rs.net.heal()
    rs.wait_healthy()
    return bad + load.same_everywhere(rs)


OPEN = 1 << 16  # the flag of a message that may get several answers


@test("Replication")
def a_question_for_records_stays_open(cx):
    """News of the commit point alone leaves a member's question open, if it asked for that. Records end it, the end of its time, and an old primary answers it too."""
    if os.path.isdir(cx.binary):
        cx.note.append("only our members ask in this way")
        return []
    rs, bad = cx.set(3), []
    c = rs.client(w="majority").app.c
    c.insert_one({"_id": 0})
    p = rs.wait_healthy()
    w = Wire(p.port, timeout=5)

    def ask(after, wait, flags=OPEN, known=Int64(0)):
        return w.run({"_pullRecords": 1, "id": Int64(99), "term": Int64(0), "after": after, "skip": Int64(0), "known": known, "wait": Int64(wait), "$db": "admin"}, flags)

    def judge(what, r, recs, more):
        if not r.get("ok") or r.get("verdict") or bool(r["recs"]) != recs or w.more != more:
            bad.append(f"{what}: {'more to come' if w.more else 'no more to come'}, {str(r)[:300]}")

    def silent(what):
        w.sock.settimeout(0.5)
        try:
            bad.append(f"{what}: another answer, {str(w.run())[:200]}")
        except Lost:
            pass
        w.sock.settimeout(5)
    end = admin(p, "replSetGetStatus")["optimes"]["appliedOpTime"]
    judge("without the flag", ask(end, 3000, 0), False, False)
    judge("without a wait", ask(end, 0), False, False)
    silent("a plain question")
    judge("news", ask(end, 3000), False, True)
    silent("nothing new")
    c.insert_one({"_id": 1})
    r = w.run()
    judge("records", r, True, False)
    silent("after records")  # not even that they are committed
    end = r["last"]
    judge("the same connection", ask(end, 300), False, True)
    t = time.time()
    judge("the end of its time", w.run(), False, False)
    if not 0.1 < time.time() - t < 2:
        bad.append(f"its time of 0.3 s ended after {time.time() - t:.2f} s")
    judge("a place that isn't there", {**(r := ask({**end, "t": Int64(77)}, 3000)), "verdict": None if r.get("verdict") == "behind" else "none"}, False, False)
    # whoever was asked is no longer primary when the answer comes
    judge("before the step-down", ask(end, 30000), False, True)
    admin(p, "replSetStepDown", 5, force=True)
    q = rs.primary(among=[s for s in rs.servers if s is not p])
    q.client(w="majority").app.c.insert_one({"_id": 2})
    r = w.run()
    judge("after the step-down", r, True, False)
    if r["last"]["t"] <= end["t"]:
        bad.append(f"after the step-down: still in term {r['last']['t']}")
    w.close()
    rs.wait_healthy()
    return bad + load.same_everywhere(rs)


@test("Replication")
def the_next_write_finds_a_question(cx):
    """Members far from each other: one majority write after the other takes one round trip each, not two, also after the primary has stepped down while it had questions."""
    trip, n, bad = 0.05, 20, []
    rs = cx.set(3)
    far = apart(rs, trip)
    time.sleep(1)  # until they know how far away they are
    for turn in range(3):
        p = rs.wait_healthy()
        c = p.client().app.get_collection("c", write_concern=WriteConcern("majority"))
        c.insert_one({"turn": turn})
        time.sleep(4 * trip)
        before, took = far[p].pulls, []
        for i in range(n):
            t = time.time()
            c.insert_one({"turn": turn, "i": i})
            took.append(time.time() - t)
        pulls, mid = (far[p].pulls - before) / n / 2, sorted(took)[n // 2]
        cx.note.append(f"{mid / trip:.2f} round trips, {pulls:.2f} questions of each member for a write")
        if not os.path.isdir(cx.binary) and (pulls > 1.4 or mid > 1.6 * trip):
            bad.append(f"turn {turn}: a write took {mid / trip:.2f} round trips and {pulls:.2f} questions of each member")
        admin(p, "replSetStepDown", 3, force=True)
        if rs.primary(among=[s for s in rs.servers if s is not p]).raw({"insert": "c", "documents": [{"after": turn}], "writeConcern": {"w": "majority", "wtimeout": 5000}}, "app").get("writeConcernError"):
            bad.append(f"turn {turn}: no majority within 5 s after the step-down")
    rs.wait_healthy()
    return bad + load.same_everywhere(rs)


@test("Replication")
def an_old_primary_whose_questions_take_long(cx):
    """It has a write that is to be undone, and reports how far it is long before it hears that its records differ. It must not take the write for committed."""
    # (one of the other two can't be elected: when both stand at once and the third doesn't answer, they can keep each other from it for long)
    rs, bad, reads = cx.set(3, members=[{}, {}, {"priority": 0}]), [], 0
    far = apart(rs, 0.01)
    for turn in range(3):
        old, c = rs.wait_healthy(), f"c{turn}"
        rest = [s for s in rs.servers if s is not old]
        old.raw({"insert": c, "documents": [{"_id": "sure"}], "writeConcern": {"w": "majority"}}, "app")
        time.sleep(0.3)
        rs.net.split([old], [far[s] for s in rest])
        rs.net.split(rest, [far[old]])
        old.raw({"insert": c, "documents": [{"_id": "undone"}], "writeConcern": {"w": 1}}, "app")
        new = rs.primary(among=rest)
        time.sleep(1.2)
        new.raw({"insert": c, "documents": [{"_id": "new"}], "writeConcern": {"w": "majority"}}, "app")
        for s in rest:
            far[s].slow = 1
        rs.net.heal()
        end, ids = time.time() + 20, []
        while "new" not in ids and time.time() < end:
            try:
                r = old.raw({"find": c, "readConcern": {"level": "majority"}, "maxTimeMS": 300, **SECONDARY}, "app")
            except (Lost, OSError):
                continue  # it starts over
            ids = [d["_id"] for d in r["cursor"]["firstBatch"]] if r.get("ok") else []
            reads += bool(ids)
            time.sleep(0.005)
            if "undone" in ids:
                bad.append(f"turn {turn}: a majority read shows the write that is to be undone")
                break
        for s in rest:
            far[s].slow = 0
        if not bad and "new" not in ids:
            bad.append(f"turn {turn}: the old primary did not catch up within 20 s")
        if bad:
            break
    cx.note.append(f"{reads} reads")
    rs.wait_healthy()
    return bad + load.same_everywhere(rs)
