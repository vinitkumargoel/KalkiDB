"""The tests. Each is a function (cx) that returns a list of problems; cx.sets makes replica sets that are removed afterwards."""
import os, random, threading, time
from pymongo.errors import PyMongoError
import load, streams
from cluster import Alone, ReplicaSet, Sharded, full

TESTS = []
BIG = "Large features and tools"


def test(feature, area=BIG):
    def add(f):
        TESTS.append((f.__name__.replace("_", "-"), area, feature, f))
        return f
    return add


class Cx:
    def __init__(self, binary, seed, seconds):
        self.binary, self.R, self.seed, self.seconds, self.open, self.note = binary, random.Random(seed), seed, seconds, [], []

    @property
    def real(self):
        """Is the program under test MongoDB itself, given as the folder with its files?"""
        return os.path.isdir(self.binary)

    def set(self, n=3, **o):
        r = ReplicaSet(self.binary, n, name=f"set{len(self.open)}", **o)
        self.open.append(r)
        return r

    def alone(self, **o):
        self.open.append(Alone(self.binary, **o))
        return self.open[-1]

    def sharded(self, **o):
        self.open.append(Sharded(self.binary, **o))
        return self.open[-1]

    def close(self):
        for r in self.open:
            r.close()

    def storm(self, rs, trouble=None, watch=0, seconds=None, every=(0.3, 2.0), **o):
        """Load on rs while trouble(rs) is called again and again. Then heals everything and judges."""
        seconds = seconds or self.seconds
        w = streams.Watch(rs, self.R, watch) if watch else None  # before the first collection is made
        l = load.Load(rs, self.seed, trouble=trouble is not None, **o)
        if w:
            w.start()
        l.start()
        end, n = time.time() + seconds, 0
        time.sleep(1)
        while time.time() < end:
            if trouble:
                trouble(rs)
                n += 1
                time.sleep(self.R.uniform(*every))
            else:
                time.sleep(0.2)
        rs.heal()
        rs.primary()
        time.sleep(1.5)  # still under load: the set must be useful again, not just alive
        l.stop()
        rs.wait_healthy()
        bad = load.judge(rs, l, need=5)
        if w:
            bad += w.judge()
        self.note.append(f"{sum(l.count.values())} operations, {n} troubles" + (f", {w.summary}" if w and hasattr(w, "summary") else ""))
        return bad


def admin(s, *a, **o):
    return s.client().admin.command(*a, **o)


# ---- nothing goes wrong but the clients fight
@test("Transactions")
def conflicts_one_member(cx):
    return cx.storm(cx.set(1), ledger_audit=True)


@test("Transactions")
def conflicts_three_members(cx):
    return cx.storm(cx.set(3), ledger_audit=True)


@test("Transactions")
def conflicts_on_very_few_keys(cx):
    return cx.storm(cx.set(1), turnover=0.4, processes=3, threads=12)


@test("Transactions")
def structure_changes_among_transactions(cx):
    """Collections and indexes appear, change and vanish while transactions run."""
    def ddl(rs):
        c = rs.client()
        try:
            for i in range(4):
                n = f"tmp{cx.R.randrange(3)}"
                c.app[n].insert_many([{"_id": j, "a": j % 7} for j in range(100)])
                c.app[n].create_index("a")
                if cx.R.random() < 0.5:
                    c.app[n].rename(n + "r", dropTarget=True)
                    c.app[n + "r"].drop()
                c.app[n].drop()
                c.app.la0.create_index([("l", 1)], name="l1")
                c.app.bank.create_index([("n", -1), ("x", 1)], name="n2")
                c.app.la0.drop_index("l1")
                c.app.bank.drop_index("n2")
        except PyMongoError as e:
            if getattr(e, "code", None) not in load.TROUBLE | {11000, 26, 27, 85, 117}:
                raise
        c.close()
    return cx.storm(cx.set(1), ddl, watch=3)


# ---- the disk of the first server gives trouble
def fail_disk(cx, rs):
    """Flushes fail for a while; then the server is killed and starts again on the disk as it is."""
    s = rs.servers[0]
    s.disk.fail()
    time.sleep(cx.R.uniform(0.1, 1.5))
    s.kill()
    s.disk.remount()
    s.start()


def fill_disk(cx, rs):
    """No space for a while. The server is started again if that stopped it."""
    s = rs.servers[0]
    name = full(s.disk.path)
    time.sleep(cx.R.uniform(1, 3))
    os.remove(name)
    time.sleep(0.3)
    if not s.up:
        s.start()


# ---- a server without a replica set: confirmed with j: true means it is on the disk
SETS_ONLY = ("lists", "exact_read", "transfer", "audit", "ticket", "claim", "causal", "old_snapshot")
SAFE = "Read and write concerns"


@test(SAFE)
def alone_killed(cx):
    return cx.storm(cx.alone(), kill_one, without=SETS_ONLY)


@test(SAFE)
def alone_power_cut(cx):
    def cut(rs):
        s = rs.servers[0]
        for _ in range(cx.R.choice([0, 0, 1, 3])):
            s.power_cut(cx.R)
            s.start(wait=False)
            time.sleep(cx.R.random() * 0.2)
        s.power_cut(cx.R)
        s.start()
    return cx.storm(cx.alone(disk_mb=2500), cut, without=SETS_ONLY, every=(0.1, 1))


@test(SAFE)
def alone_failing_disk(cx):
    return cx.storm(cx.alone(disk_mb=2500), lambda rs: fail_disk(cx, rs), without=SETS_ONLY, disk=True)


@test(SAFE)
def alone_full_disk(cx):
    return cx.storm(cx.alone(disk_mb=1400), lambda rs: fill_disk(cx, rs), without=SETS_ONLY, disk=True)


# ---- one server dies
def kill_one(rs):
    s = rs.servers[0]
    s.kill()
    s.start()


@test("Transactions")
def killed_again_and_again(cx):
    return cx.storm(cx.set(1), kill_one, every=(0.2, 1.5), watch=3)


@test("Transactions")
def power_cut_again_and_again(cx):
    def cut(rs):
        rs.servers[0].power_cut(cx.R)
        rs.servers[0].start()
    return cx.storm(cx.set(1, disk_mb=2500), cut, every=(0.2, 1.5), watch=3)


@test("Transactions")
def killed_while_starting(cx):
    """Recovery itself is interrupted, several times in a row."""
    def trouble(rs):
        s = rs.servers[0]
        s.power_cut(cx.R)
        for _ in range(cx.R.randrange(1, 5)):
            s.start(wait=False)
            time.sleep(cx.R.random() * 0.4)
            s.power_cut(cx.R)
        s.start()
    return cx.storm(cx.set(1, disk_mb=2500), trouble, every=(0.5, 1.5))


@test("Transactions")
def failing_disk(cx):
    """Flushes fail from one moment on. Nothing may be confirmed after that, and nothing confirmed before may be missing."""
    return cx.storm(cx.set(1, disk_mb=2500), lambda rs: fail_disk(cx, rs), every=(0.5, 2), disk=True)


@test("Transactions")
def full_disk(cx):
    """No space for a while. Writes are refused, confirmed ones stay, and work goes on once there is space (after a restart if it stopped)."""
    return cx.storm(cx.set(1, disk_mb=1400), lambda rs: fill_disk(cx, rs), every=(0.5, 2), disk=True)


@test("Transactions")
def big_transactions_and_power_cuts(cx):
    """Transactions of some 20 MB, more than one message or log entry holds, are there completely or not at all."""
    rs = cx.set(1, disk_mb=3000)
    s, bad, sure, pad = rs.servers[0], [], set(), "x" * 200_000
    errors = []
    c = rs.client(w="majority", socketTimeoutMS=15000, retryWrites=False)
    c.app.create_collection("big")
    end, n = time.time() + cx.seconds * 2, 0
    while time.time() < end:
        n += 1

        def one(n=n):
            try:
                with c.start_session() as x, x.start_transaction():
                    for part in range(5):
                        c.app.big.insert_many([{"_id": f"{n}/{part}/{i}", "n": n, "p": pad} for i in range(20)], session=x)
                    c.app.big.delete_many({"n": n - 3}, session=x)
                sure.add(n)
            except PyMongoError as e:
                errors.append(str(e)[:200])
        t = threading.Thread(target=one)
        t.start()
        t.join(cx.R.choice([20, 20, cx.R.random(), cx.R.random() * 2]))  # right after the confirmation, or anywhere before
        s.power_cut(cx.R)
        s.start()
        t.join()
        rs.wait_healthy()
        c.app.big.find_one()
        got = {x["_id"]: x["k"] for x in c.app.big.aggregate([{"$group": {"_id": "$n", "k": {"$sum": 1}}}])}
        if (half := {k: v for k, v in got.items() if v != 100}):
            bad.append(f"parts of transactions after a power cut: {half}")
            break
        if n in sure and n not in got:
            bad.append(f"transaction {n} was confirmed and is gone")
            break
        if n in got and n - 3 in got:
            bad.append(f"transaction {n} inserted but its delete of {n - 3} didn't happen")
            break
    cx.note.append(f"{n} power cuts, {len(sure)} confirmed")
    if n < 3 or not sure:
        bad.append(f"too few rounds ({n}) or nothing confirmed: {errors[:3]}")
    return bad + load.same_everywhere(rs)


@test("Replication")
def whole_set_loses_power(cx):
    def cut(rs):
        order = cx.R.sample(rs.servers, 3)
        for s in order:
            s.pause()
        for s in order:
            s.power_cut(cx.R)
        for s in order:
            s.start(wait=False)
        for s in order:
            s.wait_up()
        rs.primary()
    return cx.storm(cx.set(3, disk_mb=2000), cut, every=(1, 3), watch=4)


# ---- failover
@test("Replication")
def stepdown_again_and_again(cx):
    def down(rs):
        try:
            admin(rs.primary(), "replSetStepDown", 2, secondaryCatchUpPeriodSecs=1, force=cx.R.random() < 0.5)
        except PyMongoError as e:
            if getattr(e, "code", None) not in load.TROUBLE | {262, 10107, None, 189, 125}:
                raise
    return cx.storm(cx.set(3), down, every=(1, 3), watch=4)


@test("Replication")
def primary_killed_again_and_again(cx):
    def kill(rs):
        p = rs.primary()
        p.kill()
        time.sleep(cx.R.choice([0, 0.5, 2.5]))
        p.start()
    return cx.storm(cx.set(3), kill, every=(1, 3), watch=4)


@test("Replication")
def any_member_loses_power(cx):
    def cut(rs):
        s = cx.R.choice(rs.servers)
        s.power_cut(cx.R)
        time.sleep(cx.R.choice([0, 1, 2]))
        s.start()
    return cx.storm(cx.set(3, disk_mb=2000), cut, every=(0.5, 2.5), watch=4)


@test("Replication")
def primary_frozen(cx):
    """The primary stops for longer than an election takes, then goes on as if nothing had happened."""
    def freeze(rs):
        p = rs.primary()
        p.pause()
        time.sleep(cx.R.uniform(0.5, 4))
        p.resume()
    return cx.storm(cx.set(3), freeze, every=(1, 3), watch=4)


@test("Replication")
def rolling_restarts(cx):
    def roll(rs):
        for s in rs.servers:
            code = s.stop()
            if code:
                raise RuntimeError(f"{s.name} exits with {code} when asked to stop: {s.tail()}")
            s.start()
            rs.wait_healthy(lag=1)
    return cx.storm(cx.set(3), roll, every=(1, 2), watch=4, pause=0.01)


# ---- the network
@test("Replication")
def primary_cut_off(cx):
    """The primary can talk to clients but not to the others. It must not confirm majority writes nor linearizable reads."""
    def cut(rs):
        p = rs.primary()
        rs.net.split([p], [s for s in rs.servers if s is not p])
        time.sleep(cx.R.uniform(1, 5))
        rs.net.heal()
    return cx.storm(cx.set(3), cut, every=(1, 3), watch=4)


@test("Replication")
def random_splits(cx):
    """Any links fail, in one direction or both, or lose a part of the packets."""
    def cut(rs):
        a, b, c = cx.R.sample(rs.servers, 3)
        k = cx.R.randrange(5)
        if k == 0:
            rs.net.split([a], [b, c])
        elif k == 1:
            rs.net.split([a], [b])  # both still reach c
        elif k == 2:
            rs.net.drop(a, b)
            rs.net.drop(a, c)
        elif k == 3:
            rs.net.drop(b, a)
            rs.net.drop(c, a)
        else:
            for x in rs.servers:
                for y in rs.servers:
                    if x is not y:
                        rs.net.drop(x, y, chance=0.2)
        time.sleep(cx.R.uniform(0.5, 4))
        rs.net.heal()
    return cx.storm(cx.set(3), cut, every=(0.5, 2), watch=4)


@test("Replication")
def everything_at_once_five_members(cx):
    def any_(rs):
        k, some = cx.R.randrange(5), cx.R.sample(rs.servers, cx.R.choice([1, 2]))
        rest = [s for s in rs.servers if s not in some]
        if k == 0:
            rs.net.split(some, rest)
        for s in some:
            if k == 1:
                s.kill()
            elif k == 2:
                s.pause()
            elif k == 3:
                s.power_cut(cx.R)
        if k == 4:
            try:
                admin(rs.primary(), "replSetStepDown", 1, force=True)
            except PyMongoError:
                pass
        time.sleep(cx.R.uniform(0.3, 3))
        rs.heal()
    return cx.storm(cx.set(5, disk_mb=1500), any_, every=(0.2, 2), watch=4, processes=2, seconds=cx.seconds * 1.5)


@test("Replication")
def unconfirmed_writes_are_rolled_back(cx):
    """Writes only the cut-off primary has are undone when it comes back, on every kind of object; majority reads and streams never saw them."""
    return rolled_back(cx)


@test("Replication")
def unconfirmed_writes_and_a_crash(cx):
    """The same, and it was killed with them on its disk. Alone again, it must not take them for what a majority has."""
    return rolled_back(cx, crash=True)


def rolled_back(cx, crash=False):
    rs, bad = cx.set(3), []
    c = rs.client(w="majority")
    c.app.c.insert_many([{"_id": i, "v": 0, "u": i} for i in range(50)])
    c.app.c.create_index("u", unique=True)
    c.app.gone.insert_one({"_id": 1})
    p = rs.wait_healthy()
    stream = p.client().app.watch(max_await_time_ms=300)
    stream.try_next()
    old = p.client(w=1).app
    rs.net.split([p], [s for s in rs.servers if s is not p])
    # 1.5 s remain until it notices
    old.c.update_many({"_id": {"$lt": 20}}, {"$set": {"v": 1}})
    old.c.delete_many({"_id": {"$gte": 40}})
    old.c.insert_many([{"_id": i, "v": 1, "u": i} for i in range(100, 130)])
    old.fresh.insert_one({"_id": 1})
    old.gone.drop()
    try:
        old.command("createIndexes", "c", indexes=[{"key": {"v": 1}, "name": "v_1"}], commitQuorum=1, maxTimeMS=300)
    except PyMongoError:
        pass  # it may also wait for the others; what counts is that it is gone later
    r = p.client(readConcernLevel="majority").app.c
    if r.count_documents({"v": 1}) or r.count_documents({}) != 50:
        bad.append("a majority read shows writes that no majority has")
    if (e := stream.try_next()):
        bad.append(f"a change stream shows a write that no majority has: {streams.brief(e)}")
    others = [s for s in rs.servers if s is not p]
    if crash:
        p.kill()
        p.start()
        r = p.client(readConcernLevel="majority", readPreference="secondaryPreferred").app.c
        end = time.time() + 3
        while time.time() < end:
            try:
                if list(r.find({"v": 1}).max_time_ms(500)):
                    bad.append("after a restart, a majority read shows writes that no majority has")
                    break
            except PyMongoError:
                pass  # it may well say that it does not know
            time.sleep(0.1)
    q = rs.primary(among=others)
    new = q.client(w=1).app
    new.command("insert", "c", documents=[{"_id": 200, "v": 2, "u": 100}], writeConcern={"w": 2, "wtimeout": 10000})  # u: 100 also in the lost branch
    new.command("update", "c", updates=[{"q": {"_id": 5}, "u": {"$set": {"v": 2}}}], writeConcern={"w": 2, "wtimeout": 10000})
    rs.net.heal()
    rs.wait_healthy()
    want = {i: 0 for i in range(50)} | {5: 2, 200: 2}
    for s in rs.servers:
        d = s.client(readPreference="secondaryPreferred").app
        got = {x["_id"]: x["v"] for x in d.c.find()}
        if got != want:
            bad.append(f"{s.name} after the rollback: {dict(list(set(got.items()) ^ set(want.items()))[:6])}")
        names = set(d.list_collection_names()) - {"system.profile"}
        if names != {"c", "gone"}:
            bad.append(f"{s.name} has collections {sorted(names)} after the rollback")
        ix = sorted(x["name"] for x in d.c.list_indexes())
        if ix != ["_id_", "u_1"]:
            bad.append(f"{s.name} has indexes {ix} after the rollback")
    return bad + load.same_everywhere(rs)


# ---- transactions over several shards
def other(shard):
    return "shard1" if shard == "shard0" else "shard0"


def chunk_of(c, ns, low):
    """The piece of this collection that starts at `low`."""
    return c.config.chunks.find_one({"uuid": c.config.collections.find_one({"_id": ns})["uuid"], "min": low})


def move(cx, rs):
    """Moves a random piece of a collection to the other shard."""
    try:
        c = rs.routers[0].client()
        n = cx.R.choice(load.LISTS + ["app.bank", "other.ledger"])
        k = cx.R.choice(list(c.config.chunks.find({"uuid": c.config.collections.find_one({"_id": n})["uuid"]})))
        rs.admin({"moveChunk": n, "bounds": [k["min"], k["max"]], "to": other(k["shard"])})
        cx.moved = getattr(cx, "moved", 0) + 1
    except PyMongoError as e:
        if getattr(e, "code", None) not in load.TROUBLE | {None, 96, 117, 46, 63, 13388, 150, 70, 133, 236, 334}:
            raise
