"""What a set does about members that are broken rather than gone: a disk that no longer answers, damaged files, a member that was away
for too long, a first copy whose connection breaks, a new member that never comes. Nobody helps: the tests only wait."""
import glob, os, shutil, subprocess, threading, time
from pymongo.errors import PyMongoError
import load
from cluster import Lost, Server, sh
from members import SECONDARY, reconfig
from tests import test

SLOW = {"electionTimeoutMillis": 10000, "heartbeatIntervalMillis": 2000}  # the defaults
TOO_SOON = "MongoDB needs a person for this"


class Writer:
    """One client that writes one document after another, each to be on a majority. Notes when it could not."""

    def __init__(self, rs, pause=0.02):
        self.c = rs.client(w="majority", wtimeoutMS=2000, serverSelectionTimeoutMS=1000, socketTimeoutMS=3000)
        self.name, self.n, self.there, self.gap, self.last, self.over, self.pause = os.urandom(4).hex(), 0, [], 0, time.time(), False, pause
        self.t = threading.Thread(target=self.run, daemon=True)
        self.t.start()

    def run(self):
        while not self.over:
            self.n += 1
            try:
                self.c.app.w.insert_one({"_id": f"{self.name} {self.n}"})
                self.there.append(f"{self.name} {self.n}")
                self.gap, self.last = max(self.gap, time.time() - self.last), time.time()
            except PyMongoError:
                pass
            time.sleep(self.pause)

    def end(self, rs):
        """What of the confirmed writes is missing, and the longest time without one."""
        self.over = True
        self.t.join()
        self.gap = max(self.gap, time.time() - self.last)
        have = {d["_id"] for d in rs.client(readConcernLevel="majority").app.w.find()}
        lost = [i for i in self.there if i not in have]
        return [f"confirmed writes are lost: {lost[:5]}"] if lost else []


def said(s, what, seconds=0, after=0):
    """Has it said this in its log, behind so many bytes?"""
    end = time.time() + seconds
    while True:
        with open(s.log, "rb") as f:
            f.seek(after)
            if what.encode() in f.read():
                return True
        if time.time() > end:
            return False
        time.sleep(0.05)


def fill(c, mb):
    """So much log, about, and few documents. Each version has bytes of its own: of what stays the same, the log gets nothing."""
    for i in range(mb * 20):
        c.app.f.replace_one({"_id": i % 20}, {"_id": i % 20, "n": i, "d": os.urandom(50_000)}, upsert=True)


def damage(s):
    f = max(glob.glob(f"{s.dir}/*.seg"), key=os.path.getsize)
    with open(f, "r+b") as h:
        h.seek(300_000)
        h.write(b"\xa5" * 400)


def disk_stands_still(cx, pause):
    if cx.real:
        cx.note.append("MongoDB's watchdog is off by default")
        return []
    rs = cx.set(3, disk_mb=700, settings=SLOW)
    p, w = rs.primary(), Writer(rs, pause)
    time.sleep(1)
    sh("fsfreeze", "-f", p.disk.path)
    try:
        t = time.time()
        q = rs.primary(among=[s for s in rs.servers if s is not p])
        took = time.time() - t
        time.sleep(4)
        try:
            bad = [] if p.raw({"hello": 1}).get("secondary") is False else ["the member without a disk still offers itself for reads"]
            state = q.client().admin.command("replSetGetStatus")["members"]
            bad += [] if [m["stateStr"] for m in state if m["name"] == p.address] == ["RECOVERING"] else [f"it shows as {state}"]
        except Lost as e:  # the disk got stuck where nothing goes on without it, so the server ended
            bad = [] if said(p, "This server ends", 1) else [f"the member without a disk is gone, and did not say why: {e}"]
            cx.note.append("the server ended")
    finally:
        sh("fsfreeze", "-u", p.disk.path)
    try:
        p.process.wait(3)
        p.start()
    except subprocess.TimeoutExpired:
        pass
    rs.wait_healthy()
    bad += w.end(rs) + load.same_everywhere(rs)
    if took > 13.5 or w.gap > 13.5:
        bad.append(f"the next primary took {took:.1f} s, and writes stood still for {w.gap:.1f} s")
    cx.note.append(f"another primary after {took:.1f} s, longest time without a confirmed write {w.gap:.1f} s")
    return bad


@test("Replication")
def primary_whose_disk_stands_still(cx):
    """The primary's disk stops answering without an error, while a client writes now and then. Another member takes over, and the old one is back once the disk is."""
    return disk_stands_still(cx, 0.4)


@test("Replication")
def busy_primary_whose_disk_stands_still(cx):
    """The same without a pause between the writes."""
    return disk_stands_still(cx, 0)


@test("Replication")
def primary_ends_at_the_usual_settings(cx):
    """A primary that is killed is replaced long before the ten seconds that a silent one gets."""
    if cx.real:
        return []
    bad, gaps = [], []
    rs = cx.set(3, net=False, settings=SLOW)
    for _ in range(4):
        rs.wait_healthy()
        w, p = Writer(rs, 0), rs.primary()
        time.sleep(0.5)
        p.kill()
        time.sleep(4)
        p.start()
        rs.wait_healthy()
        bad += w.end(rs)
        gaps.append(w.gap)
    if max(gaps) > 3:
        bad.append("writes stood still for too long")
    cx.note.append(f"writes stood still for {', '.join(f'{g:.2f}' for g in gaps)} s")
    return bad + load.same_everywhere(rs)


@test("Replication")
def a_primary_that_one_member_is_refused_by(cx):
    """A firewall refuses one member's connections to the primary, which the others can reach: it stays primary."""
    rs = cx.set(3)
    p = rs.primary()
    term = p.client().admin.command("replSetGetStatus")["term"]
    s = rs.secondaries()[0]
    w = Writer(rs)
    mark = ["-p", "tcp", "-m", "owner", "--gid-owner", s.group_name, "--dport", str(p.port), "-j", "REJECT", "--reject-with", "tcp-reset"]
    sh("iptables", "-w", "-I", "OUTPUT", *mark)
    try:
        time.sleep(8)
        st = p.client().admin.command("replSetGetStatus")
    finally:
        sh("iptables", "-w", "-D", "OUTPUT", *mark)
    bad = [] if (st["myState"], st["term"]) == (1, term) else [f"there was an election: state {st['myState']}, term {term} to {st['term']}"]
    rs.wait_healthy()
    if w.gap > 1:
        bad.append(f"writes stood still for {w.gap:.1f} s")
    return bad + w.end(rs)


def away(cx, mb):
    rs = cx.set(3, net=False, args=["--oplogSize", "2"])
    c = rs.client(w="majority")
    c.app.a.insert_many([{"_id": i} for i in range(5000)])
    s = rs.secondaries()[0]
    rs.wait_healthy()
    s.stop()
    fill(c, mb)
    time.sleep(3)  # for the cleaner
    s.start()
    rs.wait_healthy()
    return rs, s, load.same_everywhere(rs)


def tiny(cx):
    if not cx.real:
        s = Server(cx.binary, [], name="size")
        s.start()
        s.client().app.a.insert_one({})
        size = max(os.path.getsize(f) for f in glob.glob(f"{s.dir}/*.seg"))
        s.kill()
        if size < 1 << 22:
            return True
    cx.note.append("only for a build with tiny-segments: others keep 8 GB of log for a member that is away")
    return False


@test("Replication")
def a_member_away_for_long(cx):
    """More is written than the log holds while a member is down. The others keep what it needs, so it need not copy everything."""
    if not tiny(cx):
        return []
    rs, s, bad = away(cx, 25)
    return bad + (["it had to copy everything again"] if said(s, "copies everything from the others") else [])


@test("Replication")
def a_member_away_for_too_long(cx):
    """More than they keep for it: it copies everything again, by itself."""
    if not tiny(cx):
        return []
    rs, s, bad = away(cx, 130)
    return bad + ([] if said(s, "away for longer than the others' logs go back") else ["it did not have to copy anything, so this tested nothing"])


@test("Replication")
def damaged_files_at_a_start(cx):
    """A member's file is damaged while it is down: it gets the data from the others and keeps the damaged files. Without them it refuses to start."""
    if cx.real:
        cx.note.append(TOO_SOON)
        return []
    rs = cx.set(3, net=False)
    c = rs.client(w="majority")
    c.app.a.insert_many([{"_id": i, "p": "x" * 100} for i in range(20000)])
    s = rs.secondaries()[0]
    rs.wait_healthy()
    others = [x for x in rs.servers if x is not s]
    s.stop()
    damage(s)
    files = {f: os.path.getsize(f) for f in glob.glob(f"{s.dir}/*.seg")}
    for x in others:
        x.stop()
    s.start(wait=False)
    time.sleep(3)
    bad = [] if {f: os.path.getsize(f) for f in glob.glob(f"{s.dir}/*.seg")} == files else ["it touched its files although nobody else was there"]
    for x in others:
        x.start()
    s.wait_up()
    rs.wait_healthy()
    if not glob.glob(f"{s.dir}/before-first-copy-*/*.seg"):
        bad.append("the damaged files are gone")
    return bad + load.same_everywhere(rs)


@test("Replication")
def damage_found_by_a_running_member(cx):
    """validate comes upon a damaged document on a secondary, then on the primary: each gets good data from the others, the primary after it has handed over."""
    if cx.real:
        cx.note.append(TOO_SOON)
        return []
    rs = cx.set(3, net=False)
    c = rs.client(w="majority")
    c.app.a.insert_many([{"_id": i, "p": "x" * 100} for i in range(20000)])
    w, bad = Writer(rs), []
    for s in (rs.secondaries()[0], rs.primary()):
        rs.wait_healthy(lag=1)
        damage(s)
        try:
            s.raw({"validate": "a", **SECONDARY}, "app")
        except Lost:
            pass  # it is at it already
        if not said(s, "so this server copies everything from the others", 20):
            bad.append(f"it did not copy anything: {s.tail(400)}")
        s.wait_up()
        rs.wait_healthy(lag=1)
    bad += w.end(rs)
    rs.wait_healthy()
    for s in rs.servers:
        r = s.raw({"validate": "a", **SECONDARY}, "app")
        if not r.get("valid") or r.get("nrecords") != 20000:
            bad.append(f"{s.name}: {r}")
    cx.note.append(f"longest time without a confirmed write {w.gap:.2f} s")
    return bad + load.same_everywhere(rs)


@test("Replication")
def first_copy_whose_connection_breaks(cx):
    """The network goes away several times during a first copy, for longer than any answer may take. The copy goes on where it was."""
    if cx.real:
        return []
    rs = cx.set(3)
    c = rs.client(w="majority")
    for k in range(12):
        c.app.a.insert_many([{"_id": k * 10000 + i, "p": os.urandom(2000)} for i in range(10000)])
    p, s = rs.wait_healthy(), rs.secondaries()[0]
    others = [x for x in rs.servers if x is not s]
    s.kill()
    shutil.rmtree(s.dir)
    os.mkdir(s.dir)
    at = os.path.getsize(s.log)
    s.start()
    began = said(s, "copying everything from", 20, at)
    w, cuts = Writer(rs), 0
    while not said(s, "starting over: copied", 0, at) and cuts < 4:
        rs.net.split([s], others)
        time.sleep(4)
        rs.net.heal()
        cuts += 1
        time.sleep(0.4)
    rs.wait_healthy(lag=1)
    bad = w.end(rs)
    rs.wait_healthy()
    with open(s.log) as f:
        f.seek(at)
        text = f.read()
    if text.count("copying everything from") != 1 or not began:
        bad.append(f"it began {text.count('copying everything from')} times")
    if "the first copy goes on" not in text:
        bad.append("no connection broke during the copy, so this tested nothing")
    cx.note.append(f"{cuts} breaks")
    return bad + load.same_everywhere(rs)


@test("Replication")
def new_members_that_never_come(cx):
    """Two members are added that nobody has started. One of the old ones dies: writes go on. Once the new ones are there, their votes count."""
    rs = cx.set(3, net=False)
    c = rs.client(w="majority")
    c.app.a.insert_many([{"_id": i} for i in range(1000)])
    new = [Server(rs.binary, rs.args, name=f"late{i}-{cx.seed}") for i in range(2)]
    for i, s in enumerate(new):
        reconfig(rs, lambda cfg: cfg["members"].append({"_id": 3 + i, "host": s.address}))
    s = rs.secondaries()[0]
    s.kill()
    time.sleep(3)
    w = Writer(rs)
    time.sleep(2)
    bad = [] if w.there else ["nothing can be written"]
    cfg = rs.primary().client().admin.command("replSetGetConfig")["config"]
    if any("newlyAdded" in m for m in cfg["members"]):
        bad.append("the configuration shows what is only for the members")
    s.start()
    for x in new:
        x.start()
        rs.servers.append(x)
    rs.wait_healthy(lag=1)
    end = time.time() + 15
    while (n := rs.primary().client().admin.command("replSetGetStatus")["votingMembersCount"]) != 5 and time.time() < end:
        time.sleep(0.1)
    if n != 5:
        bad.append(f"{n} members have a vote")
    for x in rs.servers[:3]:
        if x is not rs.primary():
            x.kill()
    time.sleep(2)
    c.app.a.insert_one({"_id": "with the new ones"})
    rs.heal()
    rs.wait_healthy(lag=1)
    return bad + w.end(rs)


@test("Replication")
def indexes_built_beside_the_log(cx):
    """A client waits for a majority with every write: none waits for the build of a large index. Then such indexes are made, dropped, and their collection
    renamed, which may wait for builds, while members are killed: every member has the same indexes at the end."""
    rs = cx.set(3, net=False)
    c = rs.client(w="majority", readPreference="primary")
    n = 30 if tiny(cx) else 80
    for k in range(n):
        c.app.big.insert_many([{"_id": k * 10000 + i, "a": (k * 10000 + i) * 7919 % 1000003, "b": str(i), "c": [i % 7, i % 11]} for i in range(10000)])
    rs.wait_healthy()
    w, bad = Writer(rs), []
    t = time.time()
    c.app.big.create_index([("c", 1), ("b", 1), ("a", 1)], name="first")
    took = time.time() - t
    for s in rs.secondaries():
        while not s.raw({"count": "big", "query": {"c": 1}, "hint": "first", "limit": 1, **SECONDARY}, "app")["ok"]:
            if time.time() > t + 60:
                return ["a secondary never finished the index"]
            time.sleep(0.05)
    gap = max(w.gap, time.time() - w.last)
    c.app.big.drop_index("first")
    for k in range(3):
        c.app.big.create_index([("b", 1), ("a", 1), ("n", k + 1)], name="one")
        c.app.big.update_many({"_id": {"$lt": 2000}}, {"$inc": {"a": 1}, "$set": {"b": "changed"}})
        c.app.big.delete_many({"_id": {"$gte": 5000 + 1000 * k, "$lt": 5500 + 1000 * k}})
        s = cx.R.choice(rs.secondaries())
        s.kill()
        c.app.big.create_index([("c", 1), ("a", k + 1)], name="two")
        s.start()
        c.app.big.drop_index("one")
        if k == 1:
            c.app.big.rename("other")
            c.app.other.rename("big")
        c.app.big.drop_index("two")
    c.app.big.create_index([("b", 1), ("a", 1)], name="kept")
    for s in rs.secondaries():
        s.kill()
        s.start()
    rs.wait_healthy(lag=1)
    bad += w.end(rs)
    rs.wait_healthy()
    end = time.time() + 60
    want = None
    for s in [rs.primary(), *rs.secondaries()]:
        while True:
            try:
                r = s.raw({"count": "big", "query": {"b": "changed", "a": {"$gte": 0}}, "hint": "kept", **SECONDARY}, "app")
            except Lost as e:
                r = {"ok": 0, "why": str(e)}
            if r["ok"] or time.time() > end:
                break
            time.sleep(0.1)
        names = [i["name"] for i in s.client().app.big.list_indexes()]
        want = want or (r.get("n"), names)
        if not r["ok"] or (r["n"], names) != want or names != ["_id_", "kept"]:
            bad.append(f"{s.name}: {r}, indexes {names}, the primary says {want}")
    cx.note.append(f"longest time without a confirmed write {gap:.2f} s during a build of {took:.2f} s")
    if gap > max(took / 2, 0.5):
        bad.append("writes waited for the builds")
    return bad + load.same_everywhere(rs)
