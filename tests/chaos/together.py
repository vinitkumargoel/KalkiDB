"""A sharded cluster whose replica sets all save themselves with `--backupTo`: all of it comes back as it was at one moment."""
import calendar
import collections
import random
import re
import shutil
import threading
import time

from pymongo.errors import PyMongoError
from pymongo.read_concern import ReadConcern
from pymongo.write_concern import WriteConcern

import load
from archive import make_key, place, status, tool, until
from cluster import Server
from shards import RACES
from tests import other, test

ACCOUNTS, RICH, STILL = 60, 1000, 300


class Load:
    """Money goes from account to account across shards in transactions, a row of numbers is written one after the other, and pieces move."""

    def __init__(self, cx, rs, dying):
        self.cx, self.rs, self.dying, self.stop, self.bad, self.count = cx, rs, dying, False, [], collections.Counter()
        rs.admin({"shardCollection": "app.money", "key": {"k": 1}})
        rs.admin({"shardCollection": "app.row", "key": {"_id": "hashed"}, "numInitialChunks": 4})
        c = rs.client(w="majority")
        c.app.money.insert_many([{"_id": i, "k": i, "n": RICH} for i in range(ACCOUNTS)] + [{"_id": 1000 + i, "k": i % ACCOUNTS + 0.5, "still": True} for i in range(STILL)])
        c.app.home.insert_one({"_id": 0, "n": 0})
        for at in range(10, ACCOUNTS, 10):
            rs.admin({"split": "app.money", "middle": {"k": at}})
        for i, k in enumerate(c.config.chunks.find({"uuid": c.config.collections.find_one({"_id": "app.money"})["uuid"]})):
            if i % 2:
                rs.admin({"moveChunk": "app.money", "bounds": [k["min"], k["max"]], "to": other(k["shard"])})
        self.row = []  # for each number, the optime that its writer knew before it and after it
        self.threads = [threading.Thread(target=self.guard, args=(f, i), daemon=True) for f, n in ((self.pay, 4), (self.write, 1), (self.move, 1)) for i in range(n)]
        for t in self.threads:
            t.start()

    def guard(self, f, i):
        c, R = self.rs.client(w="majority"), random.Random(f"{self.cx.seed} {f.__name__} {i}")
        while not self.stop and len(self.bad) < 5:
            try:
                f(c, R)
            except PyMongoError as e:
                code = getattr(e, "code", None)
                self.count[f"{f.__name__} failed"] += 1
                if code not in RACES | {112, 239, 246, 251, 272} | (load.TROUBLE if self.dying else set()):
                    self.bad.append(f"{f.__name__}: {e!r}"[:400])
                time.sleep(0.05)
        c.close()

    def pay(self, c, R):
        a, b = R.sample(range(ACCOUNTS), 2)
        with c.start_session() as s, s.start_transaction(ReadConcern("snapshot"), WriteConcern("majority")):
            c.app.money.update_one({"k": a, "_id": a}, {"$inc": {"n": -1}}, session=s)
            c.app.money.update_one({"k": b, "_id": b}, {"$inc": {"n": 1}}, session=s)
        self.count["paid"] += 1

    def write(self, c, R):
        i = len(self.row)
        with c.start_session(causal_consistency=True) as s:
            before = self.row[-1][1] if i else 0
            while True:  # until it is there
                try:
                    c.app.row.update_one({"_id": i}, {"$set": {"x": "x" * R.randrange(300)}}, upsert=True, session=s)
                    break
                except PyMongoError:
                    if not self.dying or self.stop:
                        raise
                    time.sleep(0.1)
            t = s.operation_time
        self.row.append((before, t.time << 32 | t.inc))

    def move(self, c, R):
        n = R.choice(["app.money", "app.row"])
        k = R.choice(list(c.config.chunks.find({"uuid": c.config.collections.find_one({"_id": n})["uuid"]})))
        c.admin.command({"moveChunk": n, "bounds": [k["min"], k["max"]], "to": other(k["shard"])})
        self.count["moved"] += 1

    def end(self):
        self.stop = True
        for t in self.threads:
            t.join(60)
            if t.is_alive():
                self.bad.append("a client still waits after a minute")
        self.cx.note.append(f"{len(self.row)} in a row, {dict(self.count)}")
        return self.bad[:3] + [f"too little happened: no {k}" for k in ("paid", "moved") if not self.count[k]]

    def judge(self, c, t):
        """What must be there of everything before an optime, and what must not."""
        bad = []
        for _ in range(2):  # and once more when what was left over has been seen to
            money = list(c.app.money.find({"still": None}))
            if len(money) != ACCOUNTS or sum(d["n"] for d in money) != ACCOUNTS * RICH:
                bad.append(f"{len(money)} accounts with {sum(d['n'] for d in money)} in all")
            still = [d["_id"] for d in c.app.money.find({"still": True})]
            if sorted(still) != list(range(1000, 1000 + STILL)):
                bad.append(f"{len(still)} still documents, {len(set(still))} different ones")
            row = sorted(d["_id"] for d in c.app.row.find())
            sure = sum(after < t for _, after in self.row)
            most = sum(before < t for before, _ in self.row) + 1
            if row != list(range(len(row))) or not sure <= len(row) <= most:
                bad.append(f"the row has {len(row)} numbers up to {row[-1:]}, it must be {sure} to {most} without a gap")
            if c.app.home.count_documents({}) != 1:
                bad.append("the collection without a shard key is gone")
            time.sleep(3)
        odd = c.admin.command({"checkMetadataConsistency": 1})["cursor"]["firstBatch"]
        return bad + [f"checkMetadataConsistency: {str(odd)[:300]}"] * bool(odd)


def common(cx, places, key, before=None):
    code, said = tool(cx, "backup", "common", *[x for p in places for x in ("--from", p)], *(["--before", before] if before else []), key=key)
    return re.search(r"--before (\d+:\d+)", said).group(1) if code == 0 else None, said


def rebuild(cx, rs, places, key, before, check, goes_on=False):
    """All sets on new servers with other addresses. `goes_on`: they save themselves to the same places, like those before them."""
    new = [Server(cx.binary, ["--replSet", s.name, "--configsvr" if s.name == "config" else "--shardsvr"]) for s in rs.sets]
    hosts = [x for s, n in zip(rs.sets, new) for x in ("--hosts", f"{s.name}/{n.address}")]
    routers, said = [], ""
    try:
        for p, s in zip(places, new):
            code, out = tool(cx, "restore", "--from", p, "--dbpath", s.dir, "--before", before, *hosts, key=key)
            said += out
            if code or "WARNING" in out:
                return [f"restore before {before} fails: {out}"]
        for s, old in sorted(zip(new, rs.sets), key=lambda x: x[1].name != "config"):
            if goes_on:
                s.args += ["--backupTo", places[rs.sets.index(old)], "--backupEvery", "1", *(["--backupKey", key] if key else [])]
            s.start()
            r = s.raw({"replSetInitiate": {"_id": old.name, "members": [{"_id": 0, "host": s.address}], **({"configsvr": True} if old.name == "config" else {})}})
            if r["ok"] != 1:
                return [f"{old.name} makes no set: {r}"]
        if not all(until(lambda: s.raw({"hello": 1})["isWritablePrimary"]) for s in new):
            return ["a restored set has no primary"]
        # transactions cut off between promise and commit: the shards settle these by themselves
        half = sum(len({d["txn"] for d in s.client().config.promisedTransactions.find()}) for s in new[:2])
        cx.note.append(f"{half} promises open")
        r = Server(cx.binary, ["--configdb", f"config/{new[2].address}"], program="mongos").start()
        routers.append(r)
        t, bad, start = before.split(":"), [], time.time()
        for s in new[:2]:
            if not until(lambda: not s.client().config.promisedTransactions.count_documents({}), 20):
                bad.append(f"promises are still open on a restored shard: {s.tail()}, {[{**d, 'changes': 0} for d in s.client().config.promisedTransactions.find()]}, decided: {[list(x.client().config.decidedTransactions.find()) for x in new[:2]]}, {s.client().admin.command('serverStatus')['transactions']}")
        cx.note[-1] += f", settled after {time.time() - start:.1f} s"
        bad += check(r.client(), int(t[0]) << 32 | int(t[1]))
        if goes_on and not bad:
            bad += lines_differ(cx, places, key, before)
        return [f"before {before}: {b}\n{said}" for b in bad]
    finally:
        for s in new + routers:
            s.kill()
            shutil.rmtree(s.dir, ignore_errors=True)


def lines_differ(cx, places, key, before):
    """Each place has the old history and the new one now. They are never mixed."""
    until(lambda: common(cx, places, key)[0] not in (None, before) and all(tool(cx, "backup", "list", "--from", p, key=key)[1].count("Full backups: 0") == 0 for p in places))
    got, out = common(cx, places, key)
    begins = [re.findall(r"from (\S+ \S+) UTC to", tool(cx, "backup", "list", "--from", p, key=key)[1])[-1] for p in places]
    of = lambda m: set(re.findall(r"--line (\S+)", common(cx, places, key, m)[1]))
    old, new = of(before), of(got)
    bad = [] if len(old) == len(new) == 3 and not old & new else [f"common mixes the lines: {old} for {before} and {new} for {got}, {out}"]
    if len(set(begins)) > 1:
        # when some had begun anew and others had not
        m = f"{int(calendar.timegm(time.strptime(max(begins), '%Y-%m-%d %H:%M:%S')))}:0"
        if (r := common(cx, places, key, m))[0]:
            bad.append(f"common finds {m} good: {r[1]}")
        cx.note.append("a moment between the lines refused")
    return bad


def run(cx, dying):
    rs = cx.sharded()
    key = make_key(cx) if cx.seed % 2 else None
    places = [place(cx, s.name) for s in rs.sets]
    for p, r in zip(places, rs.sets):
        s = r.servers[0]
        s.stop()
        s.args += ["--backupTo", p, "--backupEvery", "1", "--backupFull", "0.002", *(["--backupKey", key] if key else [])]
        s.start()
    rs.wait_healthy()
    w, moments, half = Load(cx, rs, dying), [], []
    until(lambda: all(status(s.servers[0]).get("lastFullBackup") for s in rs.sets))
    until(lambda: common(cx, places, key)[0])
    first, end = common(cx, places, key)[0], time.time() + cx.seconds
    while time.time() < end and len(w.bad) < 5:
        time.sleep(cx.R.uniform(0.5, 2))
        if w.row:
            t = w.row[-1][1]
            moments.append(f"{t >> 32}:{(t & 0xffffffff) + cx.R.randrange(3)}")
            # just before a transaction over two shards was decided, and just after: promises are open then
            s = cx.R.choice(rs.sets[:2]).servers[0]
            for d in s.client().local["oplog.rs"].find({"ns": "config.decidedTransactions", "op": "i"}).sort("$natural", -1).limit(1):
                half.append(f"{d['ts'].time}:{d['ts'].inc + cx.R.randrange(2)}")
        if dying:
            s = cx.R.choice(rs.servers)
            s.kill()
            time.sleep(cx.R.choice([0, 0.3, 1]))
            s.start()
    if dying:
        rs.heal()
        rs.wait_healthy()
    bad = w.end()
    # nothing changes any more, and still all of it is there soon
    last, said = w.row[-1][1], [None, ""]

    def there():
        said[:] = common(cx, places, key)
        t = said[0].split(":")
        return int(t[0]) << 32 | int(t[1]) > last
    if not until(there, 30):
        return bad + [f"the backups don't get to {last >> 32}:{last & 0xffffffff}: {said[1]}"]
    for r in rs.sets:
        r.servers[0].stop()
    moments, half = ([m for m in v if first and tuple(map(int, m.split(":"))) > tuple(map(int, first.split(":")))] for v in (moments, half))
    if len(moments) < 2 or len(half) < 2:
        return bad + [f"only {len(moments)} and {len(half)} moments to try, from {first} on"]
    for m in [said[0], *cx.R.sample(moments, 1), *cx.R.sample(half[:-1], 1), half[-1]]:
        got, out = common(cx, places, key, m)
        bad += rebuild(cx, rs, places, key, m, w.judge, goes_on=not dying and m == half[-1]) if got == m else [f"common --before {m} says {out}"]
    code, said = tool(cx, "restore", "--from", places[0], "--dbpath", f"{places[0]}-no", "--before", time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()), key=key)
    if code == 0 or "sharded cluster" not in said:
        bad.append(f"a time is taken for a moment of a cluster: {said}")
    for r in rs.sets:
        r.servers[0].start()
    return bad


@test("Sharding")
def a_cluster_comes_back_to_one_moment(cx):
    """Config servers and shards save themselves while money goes between shards and pieces move. Brought back to one moment, the cluster has all from before it, nothing from after it, and no half of anything."""
    return run(cx, False)


@test("Sharding")
def a_cluster_comes_back_after_its_servers_died(cx):
    """The same, while shards, the config server and routers are killed."""
    return run(cx, True)
