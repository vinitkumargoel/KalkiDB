"""The tests. Each is a function (cx) that returns a list of problems; cx.sets makes replica sets that are removed afterwards."""
import itertools, os, random, threading, time, uuid
from datetime import datetime, timezone
import pymongo
from bson import Binary, Int64, Timestamp
from pymongo.errors import OperationFailure, PyMongoError
from pymongo.write_concern import WriteConcern
import load, streams
from cluster import Alone, Lost, ReplicaSet, Sharded, full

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
    def trouble(rs):
        s = rs.servers[0]
        s.disk.fail()
        time.sleep(cx.R.uniform(0.1, 1.5))
        s.kill()
        s.disk.remount()
        s.start()
    return cx.storm(cx.alone(disk_mb=2500), trouble, without=SETS_ONLY, disk=True)


@test(SAFE)
def alone_full_disk(cx):
    def trouble(rs):
        s = rs.servers[0]
        name = full(s.disk.path)
        time.sleep(cx.R.uniform(1, 3))
        os.remove(name)
        time.sleep(0.3)
        if not s.up:
            s.start()
    return cx.storm(cx.alone(disk_mb=1400), trouble, without=SETS_ONLY, disk=True)


# ---- one server dies
def kill_one(rs, among=None):
    s = among or rs.servers[0]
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
    rs = cx.set(1, disk_mb=2500)

    def trouble(rs):
        s = rs.servers[0]
        s.disk.fail()
        time.sleep(cx.R.uniform(0.1, 1.5))
        s.kill()
        s.disk.remount()
        s.start()
    return cx.storm(rs, trouble, every=(0.5, 2), disk=True)


@test("Transactions")
def full_disk(cx):
    """No space for a while. Writes are refused, confirmed ones stay, and work goes on once there is space (after a restart if it stopped)."""
    rs = cx.set(1, disk_mb=1400)

    def trouble(rs):
        s = rs.servers[0]
        name = full(s.disk.path)
        time.sleep(cx.R.uniform(1, 3))
        os.remove(name)
        time.sleep(0.3)
        if not s.up:
            s.start()
    return cx.storm(rs, trouble, every=(0.5, 2), disk=True)


@test("Transactions")
def big_transactions_and_power_cuts(cx):
    """Transactions of some 20 MB, more than one message or log entry holds, are there completely or not at all."""
    rs = cx.set(1, disk_mb=3000)
    s, bad, sure, pad = rs.servers[0], [], set(), "x" * 200_000
    errors = []
    c = rs.client(w="majority", socketTimeoutMS=15000, retryWrites=False)
    c.app.create_collection("big")
    import threading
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
        c.app.big.find_one()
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


# ---- copies that fall behind
@test("Replication")
def lagging_copy_catches_up(cx):
    rs = cx.set(3)
    lame = cx.R.choice(rs.secondaries())

    def lag(rs):
        lame.pause()
        time.sleep(cx.R.uniform(1, 4))
        lame.resume()
    return cx.storm(rs, lag, every=(0.2, 1), watch=4)


@test("Replication")
def new_member_copies_under_load(cx):
    """Members join while everything changes, one is killed in the middle of copying; the copy must be exact."""
    rs = cx.set(1)
    c = rs.client(w=1)
    c.bulk.ballast.insert_many([{"_id": i, "p": "y" * 1000, "a": i % 97} for i in range(60000)])
    c.bulk.ballast.create_index("a")
    from cluster import Server

    def reconfig(change):
        for _ in range(60):
            cfg = admin(rs.primary(), "replSetGetConfig")["config"]
            change(cfg)
            cfg["version"] += 1
            try:
                admin(rs.primary(), "replSetReconfig", cfg)
                return
            except PyMongoError as e:
                err = e
                time.sleep(0.5)
        raise err

    def trouble(rs):
        if len(rs.servers) >= 3:
            for _ in range(3):
                c.bulk.ballast.update_many({"a": cx.R.randrange(97)}, {"$inc": {"n": 1}})
            return
        s = Server(rs.binary, rs.args, name=f"late{len(rs.servers)}-{cx.seed}").start()
        n = len(rs.servers)
        rs.servers.append(s)
        reconfig(lambda cfg: cfg["members"].append({"_id": n, "host": s.address, "priority": 0, "votes": 0}))
        time.sleep(cx.R.uniform(0.1, 0.6))
        s.kill()
        c.bulk.ballast.delete_many({"a": n})
        c.bulk.ballast.insert_many([{"_id": f"{n}/{i}", "a": i % 97} for i in range(3000)])
        s.start()
    bad = cx.storm(rs, trouble, watch=3, every=(0.5, 1), pause=0.005)
    if len(rs.servers) != 3:
        bad.append(f"{len(rs.servers)} members, expected 3")
    rs.wait_healthy()
    reconfig(lambda cfg: cfg["members"][1].update(priority=5, votes=1))
    reconfig(lambda cfg: cfg["members"][2].update(priority=1, votes=1))
    end = time.time() + 40
    while rs.primary() is not rs.servers[1] and time.time() < end:
        time.sleep(0.2)
    if rs.primary() is not rs.servers[1]:
        bad.append("the member with the highest priority did not take over within 40 s")
    return bad


@test("Replication")
def copy_too_old_for_the_log(cx):
    """A member returns after its place in the log was overwritten. It must not serve wrong data; emptied, it copies everything."""
    rs, bad = cx.set(3, args=["--oplogSize", "16"]), []
    c = rs.client(w=1)
    c.app.c.insert_one({"_id": 0})
    rs.wait_healthy()
    late = cx.R.choice(rs.secondaries())
    late.stop()
    log = rs.primary().client().local.oplog.rs
    first = log.find_one(sort=[("$natural", 1)])["ts"]
    mark = log.find_one(sort=[("$natural", -1)])["ts"]
    end = time.time() + 100
    i = 0
    while time.time() < end and log.find_one(sort=[("$natural", 1)])["ts"] <= mark:
        c.app.fill.insert_many([{"_id": i + j, "p": "z" * 100_000} for j in range(100)])
        c.app.fill.delete_many({"_id": {"$lt": i}})
        i += 100
        time.sleep(0.1)
    if log.find_one(sort=[("$natural", 1)])["ts"] <= mark:
        return [f"the log keeps growing past its size: still starts at {first} after {i * 0.1:.0f} MB"]
    # the stream from before is gone too, and says so
    try:
        with c.watch(start_at_operation_time=mark, max_await_time_ms=100) as s:
            s.try_next()
        bad.append("a change stream started at a time the log no longer has")
    except OperationFailure as e:
        if e.code != 286:
            bad.append(f"a stream from before the log starts: error {e.code}, not 286 ChangeStreamHistoryLost")
    late.start()
    time.sleep(4)
    st = admin(rs.primary(), "replSetGetStatus")["members"]
    m = next(x for x in st if x["name"] == late.address)
    if m["state"] == 2:
        rs.wait_healthy()  # copying everything again by itself is fine as well
    else:
        try:
            n = late.client(readPreference="secondaryPreferred").app.fill.count_documents({})
            bad.append(f"a member that is too old, in state {m['stateStr']}, answers reads ({n} documents)")
        except PyMongoError:
            pass
        late.stop()
        import shutil
        shutil.rmtree(late.dir)
        os.mkdir(late.dir)
        late.start()
        rs.wait_healthy()
    return bad + load.same_everywhere(rs)


@test("Replication")
def kinds_of_members(cx):
    """Priority 0, hidden, delayed and arbiter members do what they are for."""
    rs, bad = cx.set(5, members=[{"priority": 2}, {"priority": 1}, {"priority": 0, "hidden": True}, {"priority": 0, "secondaryDelaySecs": 4, "hidden": True}, {"arbiterOnly": True}],
                settings={}), []
    a, b, hidden, delayed, arbiter = rs.servers
    h = admin(rs.primary(), "hello")
    if sorted(h["hosts"]) != sorted([a.address, b.address]) or h.get("arbiters") != [arbiter.address] or h.get("passives"):
        bad.append(f"hello lists hosts {h.get('hosts')}, passives {h.get('passives')}, arbiters {h.get('arbiters')}")
    for s, k in ((hidden, "hidden"), (delayed, "secondaryDelaySecs"), (arbiter, "arbiterOnly")):
        if not admin(s, "hello").get(k):
            bad.append(f"hello of the {k} member doesn't say so")
    c = rs.client(w=2)
    c.app.c.insert_one({"_id": 1, "at": time.time()})
    t0 = time.time()
    see = lambda s: s.client(readPreference="secondaryPreferred").app.c.find_one({"_id": 1})
    while not see(hidden) and time.time() < t0 + 5:
        time.sleep(0.05)
    if not see(hidden):
        bad.append("the hidden member doesn't get writes")
    if see(delayed) and time.time() < t0 + 3:
        bad.append("the delayed member has the write at once")
    while not see(delayed) and time.time() < t0 + 20:
        time.sleep(0.1)
    if not 3 < time.time() - t0 < 12:
        bad.append(f"a delay of 4 s took {time.time() - t0:.1f} s")
    try:
        see(arbiter)
        bad.append("the arbiter answers reads")
    except PyMongoError:
        pass
    a.kill()
    p = rs.primary(among=[b, hidden, delayed, arbiter])
    if p is not b:
        bad.append(f"{p.name} with priority 0 became primary")
    b.kill()
    time.sleep(5)
    for s in (hidden, delayed, arbiter):
        if admin(s, "hello")["isWritablePrimary"]:
            bad.append("a member with priority 0 became primary")
    a.start()
    b.start()
    end = time.time() + 40
    while rs.primary() is not a and time.time() < end:
        time.sleep(0.2)
    if rs.primary() is not a:
        bad.append("the member with the highest priority did not take over again")
    return bad


@test("Replication")
def only_one_leader_a_term(cx):
    """Two members, no majority without the other: a lone member never confirms, and no term ever has two leaders."""
    rs, bad, leaders = cx.set(3), [], {}
    end = time.time() + cx.seconds
    while time.time() < end:
        k = cx.R.sample(rs.servers, 2)
        rs.net.split(k[:1], [s for s in rs.servers if s is not k[0]])
        if cx.R.random() < 0.5:
            rs.net.split(k[1:], [s for s in rs.servers if s is not k[1]])  # now nobody has a majority
        for _ in range(cx.R.randrange(5, 40)):
            for s in rs.servers:
                h = admin(s, "hello")
                if h["isWritablePrimary"]:
                    e = str(h["electionId"])
                    if leaders.setdefault(e, s.name) != s.name:
                        bad.append(f"two leaders in term {e}: {leaders[e]} and {s.name}")
            time.sleep(0.05)
        rs.net.heal()
        time.sleep(cx.R.random())
    # no majority at all: majority writes time out, and the leader gives up
    p = rs.wait_healthy()
    for s in rs.servers:
        if s is not p:
            s.kill()
    r = p.raw({"insert": "c", "documents": [{"_id": 1}], "writeConcern": {"w": "majority", "wtimeout": 1000}}, "app")
    if r["ok"] == 1 and "writeConcernError" not in r:
        bad.append("a lone member confirmed a majority write")
    time.sleep(4)
    if admin(p, "hello")["isWritablePrimary"]:
        bad.append("a leader without a majority still leads after 4 s")
    rs.heal()
    rs.wait_healthy()
    cx.note.append(f"{len(leaders)} terms")
    return bad + (["too few elections"] if len(leaders) < 2 else [])


# ---- writes and commits sent twice
def until_leader(rs, s, cmd, db="admin"):
    """Sends cmd until a primary takes it. Returns its answer."""
    for _ in range(40):
        try:
            r = s.raw(cmd, db)
            if r["ok"] == 1 or r.get("code") not in (10107, 11600, 11602, 13435, 13436, 189, 91):
                return r
        except (Lost, OSError):
            pass
        time.sleep(0.25)
        s = rs.primary()
    raise RuntimeError(f"no primary took {next(iter(cmd))}")


@test("Retryable writes")
def same_write_sent_to_the_next_primary(cx):
    """The answer got lost with the old primary; the client repeats the write at the new one, or after a power cut. It counts once."""
    rs, bad = cx.set(3, disk_mb=1500), []
    c = rs.client(w="majority")
    wc = {"w": "majority", "wtimeout": 15000}
    fam = lambda q, **o: {"findAndModify": "c", "query": {"_id": q} if not isinstance(q, dict) else q, **o}
    inc = {"$inc": {"n": 1}}
    writes = {
        "update of two": {"update": "c", "updates": [{"q": {"_id": 1}, "u": inc}, {"q": {"_id": 2}, "u": inc}]},
        "update that finds nothing": {"update": "c", "updates": [{"q": {"_id": "none"}, "u": inc}]},
        "update that changes nothing": {"update": "c", "updates": [{"q": {"_id": 1}, "u": {"$set": {"s": 1}}}]},
        "update by pipeline": {"update": "c", "updates": [{"q": {"_id": 5}, "u": [{"$set": {"n": {"$add": ["$n", 1]}}}]}]},
        "replacement": {"update": "c", "updates": [{"q": {"_id": 6}, "u": {"r": 1}}]},
        "upsert that inserts": {"update": "c", "updates": [{"q": {"_id": "up1"}, "u": inc, "upsert": True}]},
        "upsert that updates": {"update": "c", "updates": [{"q": {"_id": 7}, "u": inc, "upsert": True}]},
        "two upserts of the same": {"update": "c", "updates": [{"q": {"_id": "up2"}, "u": inc, "upsert": True}, {"q": {"_id": "up2"}, "u": inc, "upsert": True}]},
        "insert of many": {"insert": "c", "documents": [{"_id": f"i{i}"} for i in range(50)]},
        "insert of many, numbered out of order": {"insert": "c", "documents": [{"_id": f"o{i}"} for i in range(300)], "stmtIds": [i * 77 % 300 for i in range(300)]},
        "insert, one of them a double": {"insert": "c", "documents": [{"_id": "j1"}, {"_id": 1}, {"_id": "j2"}], "ordered": False},
        "delete": {"delete": "c", "deletes": [{"q": {"n": 0, "_id": {"$gte": 20}}, "limit": 1}]},
        "delete of nothing": {"delete": "c", "deletes": [{"q": {"_id": "none"}, "limit": 1}]},
        "findAndModify, new": fam(3, update=inc, new=True),
        "findAndModify, old": fam(8, update=inc),
        "findAndModify by sort": fam({"n": 0, "_id": {"$gte": 30}}, update=inc, sort={"_id": -1}),
        "findAndModify, replacement": fam(9, update={"r": 2}, new=True),
        "findAndModify by pipeline": fam(10, update=[{"$set": {"n": {"$add": ["$n", 7]}}}], new=True),
        "findAndModify that removes": fam(4, remove=True),
        "findAndModify that finds nothing": fam("none", update=inc),
        "findAndModify that changes nothing": fam(11, update={"$set": {"s": 1}}, new=True),
        "findAndModify, upsert that inserts, new": fam("up3", update=inc, upsert=True, new=True),
        "findAndModify, upsert that inserts, old": fam("up4", update=inc, upsert=True),
        "findAndModify, upsert that updates": fam(12, update=inc, upsert=True, new=True),
    }

    def pick(r):
        out = {k: r.get(k) for k in ("ok", "n", "nModified", "value", "upserted", "lastErrorObject")}
        return {**out, "code": r.get("code"), "writeErrors": [(e["index"], e["code"]) for e in r.get("writeErrors", [])]}
    for how in ("again", "stepdown", "kill", "power"):
        c.app.c.drop()
        c.app.c.insert_many([{"_id": i, "n": 0, "s": 1} for i in range(40)])
        p, sent = rs.primary(), []
        for name, w in writes.items():
            cmd = {**w, "lsid": {"id": Binary(uuid.uuid4().bytes, 4)}, "txnNumber": Int64(1), "writeConcern": wc}
            answer = p.raw(cmd, "app")
            if answer["ok"] != 1 or "writeConcernError" in answer:
                return bad + [f"{name} on a healthy set answers {answer}"]
            sent.append((name, cmd, pick(answer)))
        before = list(c.app.c.find().sort("_id", 1))
        if how == "stepdown":
            try:
                admin(p, "replSetStepDown", 3, force=True)
            except PyMongoError:
                pass
            p = rs.primary(among=[s for s in rs.servers if s is not p])
        elif how == "kill":
            p.kill()
            p2 = rs.primary()
            p.start()
            p = p2
        elif how == "power":
            for s in rs.servers:
                s.power_cut(cx.R)
            rs.heal()
            p = rs.wait_healthy()
        for name, cmd, first in sent:
            r = until_leader(rs, p, cmd, "app")
            if pick(r) != first:
                bad.append(f"{name}, repeated after {how}: {pick(r) if r['ok'] == 1 else r}, first {first}")
        after = list(c.app.c.find().sort("_id", 1))
        if before != after:
            bad.append(f"writes repeated after {how} counted twice: {[x for x in after if x not in before][:4]}")
    return bad


@test("Retryable writes")
def many_upserts_of_one_document_and_each_repeated(cx):
    """Twelve clients make or change the same new document at the same moment, then each repeats its own write. Repeats answer the same and count nothing."""
    from concurrent.futures import ThreadPoolExecutor
    rs, bad, n, end = cx.set(1), [], 0, time.time() + cx.seconds
    s = rs.primary()
    s.client().app.c.create_index("u", unique=True)
    kinds = [
        lambda k: {"findAndModify": "c", "query": {"_id": k}, "update": {"$inc": {"n": 1}, "$setOnInsert": {"u": k}}, "upsert": True, "new": True},
        lambda k: {"findAndModify": "c", "query": {"_id": k}, "update": {"$inc": {"n": 1}, "$setOnInsert": {"u": k}}, "upsert": True},
        lambda k: {"findAndModify": "c", "query": {"u": k}, "update": {"$inc": {"n": 1}, "$setOnInsert": {"_id": k}}, "upsert": True, "new": True},
        lambda k: {"update": "c", "updates": [{"q": {"_id": k}, "u": {"$inc": {"n": 1}, "$setOnInsert": {"u": k}}, "upsert": True}]},
    ]
    keep = lambda r: {k: r.get(k) for k in ("ok", "code", "n", "nModified", "value", "upserted", "lastErrorObject", "writeErrors")}
    with ThreadPoolExecutor(12) as pool:
        while time.time() < end and len(bad) < 5:
            n += 1
            cmds = [{**cx.R.choice(kinds)(n), "lsid": {"id": Binary(uuid.uuid4().bytes, 4)}, "txnNumber": Int64(1)} for _ in range(12)]
            first = [keep(r) for r in pool.map(lambda c: s.raw(c, "app"), cmds)]
            before = s.client().app.c.find_one({"_id": n})
            again = [keep(r) for r in pool.map(lambda c: s.raw(c, "app"), cmds)]
            done = sum(r["ok"] == 1 and not r["writeErrors"] for r in first)
            if before["n"] != done:
                bad.append(f"{done} writes confirmed, and the document counts {before['n']}")
            if s.client().app.c.find_one({"_id": n})["n"] != before["n"] + sum(r["ok"] == 1 and not r["writeErrors"] for r, f in zip(again, first) if f["ok"] != 1 or f["writeErrors"]):
                bad.append("a repeat was counted")
            for c, x, y in zip(cmds, first, again):
                if x["ok"] == 1 and not x["writeErrors"] and x != y:
                    bad.append(f"{next(iter(c))}: first {x}, repeated {y}")
    cx.note.append(f"{n} documents")
    return bad[:5]


@test("Transactions")
def commit_repeated_after_failover(cx):
    """commitTransaction repeated at the new primary says yes again; a transaction that only the dead primary knew is over."""
    rs, bad = cx.set(3), []
    c = rs.client(w="majority")
    c.app.create_collection("c")
    wc = {"w": "majority", "wtimeout": 15000}
    for n in range(1, 7):
        lsid = {"id": Binary(uuid.uuid4().bytes, 4)}
        t = {"lsid": lsid, "txnNumber": Int64(n), "autocommit": False}
        p = rs.wait_healthy()
        committed = n % 2
        steps = [({"insert": "c", "documents": [{"_id": n}], **t, "startTransaction": True}, "app"), ({"insert": "c", "documents": [{"_id": -n}], **t}, "app")]
        for cmd, db in steps + [({"commitTransaction": 1, **t, "writeConcern": wc}, "admin")] * committed:
            r = p.raw(cmd, db)
            if r["ok"] != 1 or "writeConcernError" in r:
                return bad + [f"{next(iter(cmd))} on a healthy set answers {r}"]
        if n < 5:
            p.kill()
        else:
            try:
                admin(p, "replSetStepDown", 3, force=True)
            except PyMongoError:
                pass
        q = rs.primary(among=[s for s in rs.servers if s is not p])
        r = until_leader(rs, q, {"commitTransaction": 1, **t, "writeConcern": wc})
        if committed and r["ok"] != 1:
            bad.append(f"commit repeated at the new primary: {r['code']} {r['errmsg']}")
        elif not committed and (r["ok"] == 1 or r["code"] != 251 or "TransientTransactionError" not in r.get("errorLabels", [])):
            bad.append(f"commit of a transaction that died with the old primary: {r}, expected 251 and TransientTransactionError")
        rs.heal()
        rs.wait_healthy()
        there = c.app.c.count_documents({"_id": {"$in": [n, -n]}})
        if there != (2 if committed else 0):
            bad.append(f"{there} of 2 documents of a transaction that was {'committed' if committed else 'not committed'}")
        # and it blocks nobody
        c.app.c.update_one({"_id": n}, {"$set": {"after": 1}}, upsert=True)
    return bad


# ---- streams
@test("Change streams")
def streams_interrupted_all_the_time(cx):
    return cx.storm(cx.set(1), watch=8)


@test("Change streams")
def streams_on_every_member(cx):
    """Streams move between primary and secondaries, with tokens from one used at another, while the primary changes."""
    def down(rs):
        try:
            admin(rs.primary(), "replSetStepDown", 1, force=True)
        except PyMongoError:
            pass
    return cx.storm(cx.set(3), down, watch=9, every=(2, 4), processes=2)


@test("Change streams")
def streams_with_every_kind_of_change(cx):
    """Updates of every shape on nested documents: replaying what updateDescription says must rebuild each document."""
    rs, R = cx.set(1), cx.R
    w = streams.Watch(rs, R, 3, breaks=0.05, scopes=(None, "app", "app.d")).start()
    c = rs.client(w="majority")
    d = c.app.d
    val = lambda: R.choice([1, 2.5, "s", None, True, [1, 2], {"x": 1, "y": [1, {"z": 2}]}, datetime(2026, 1, 1), [], {}])
    end, n = time.time() + cx.seconds / 2, 0
    while time.time() < end:
        i, f = R.randrange(20), R.choice(["a", "b", "a.b", "b.x", "a.0", "l", "l.1", "l.3.k", "x.y.z", "12"])
        u = R.choice([{"$set": {f: val()}}, {"$unset": {f: 1}}, {"$push": {f: {"$each": [val(), val()], "$slice": R.choice([-3, 3, 5])}}}, {"$inc": {f: 1}}, {"$pop": {f: R.choice([1, -1])}}, {"$pull": {f: 1}}, {"$rename": {f: "r" + f}},
                      [{"$set": {f: "$a", "n": {"$add": [1, 2]}}}, {"$unset": "b"}], [{"$replaceWith": {"_id": "$_id", "l": "$l", "q": val()}}], [{"$set": {"l": {"$slice": ["$l", 2]}}}]])
        k = R.random()
        try:
            if k < 0.7:
                d.update_one({"_id": i}, u, upsert=True)
            elif k < 0.75:
                d.replace_one({"_id": i}, {"a": val(), "l": [val() for _ in range(5)]}, upsert=True)
            elif k < 0.8:
                d.delete_one({"_id": i})
            elif k < 0.85:
                with c.start_session() as s, s.start_transaction():
                    for j in range(R.randrange(1, 5)):
                        d.update_one({"_id": i}, {"$set": {f"t{j}": val()}}, upsert=True, session=s)
                        d.delete_one({"_id": R.randrange(20)}, session=s)
            elif k < 0.855:
                d.rename("e", dropTarget=True)
            elif k < 0.857:
                c.app.e.drop()
            elif k < 0.86:
                c.drop_database("app2")
            else:
                c.app2.x.update_many({}, {"$inc": {"n": 1}})
                c.app2.x.insert_one({"n": R.randrange(9)})
            n += 1
        except OperationFailure as e:
            if e.code not in (2, 28, 14, 56, 40, 16837, 26, 112, 28689, 28724, 17124, 17053, 10065):  # which code an update is refused with is for the harness
                raise
    # drop and rename end a stream on that collection, which is another case
    w.watchers = [x for x in w.watchers if not x.scope or "." not in x.scope or (setattr(x, "stopping", True), False)[1]]
    bad = w.judge()
    cx.note.append(f"{n} changes, {getattr(w, 'summary', '')}")
    return bad


@test("Change streams")
def readers_that_the_log_overtakes(cx):
    """The log and a capped collection run past slow readers. They must be told, never skip in silence; one that keeps up gets everything."""
    rs, bad = cx.set(1, args=["--oplogSize", "16"]), []
    s = rs.primary()
    c = s.client()
    s.raw({"setParameter": 1, "syncdelay": 1})  # MongoDB cuts its log only behind a checkpoint, once a minute
    c.app.create_collection("cap", capped=True, size=1 << 20)
    c.app.cap.insert_many([{"_id": -i, "n": -i} for i in range(10, 0, -1)])
    c.app.c.insert_many([{"_id": -i, "n": -i} for i in range(10, 0, -1)])
    log = c.local.oplog.rs
    mark = log.find_one({"ns": "app.c"}, sort=[("$natural", 1)]) or log.find_one(sort=[("$natural", -1)])
    mark = mark["ts"]

    def begin(db, cmd):
        r = s.raw(cmd, db)
        if not r.get("ok"):
            raise RuntimeError(f"{cmd}: {r}")
        return r["cursor"]

    slow = {
        "change stream": ("app", "c", begin("app", {"aggregate": "c", "pipeline": [{"$changeStream": {"startAtOperationTime": mark}}], "cursor": {"batchSize": 1}})),
        "tailable cursor on the log": ("local", "oplog.rs", begin("local", {"find": "oplog.rs", "filter": {"ts": {"$gte": mark}}, "tailable": True, "awaitData": True, "batchSize": 1})),
        "cursor on the log": ("local", "oplog.rs", begin("local", {"find": "oplog.rs", "filter": {}, "batchSize": 1})),
        "tailable cursor on a capped collection": ("app", "cap", begin("app", {"find": "cap", "tailable": True, "awaitData": True, "batchSize": 1})),
        "cursor on a capped collection": ("app", "cap", begin("app", {"find": "cap", "batchSize": 1})),
    }
    token = slow["change stream"][2]["postBatchResumeToken"]

    got, stop, last = {"stream": [], "capped": []}, threading.Event(), [None]

    def follow(kind):
        k = s.client()
        try:
            if kind == "stream":
                with k.app.c.watch([{"$match": {"operationType": "insert"}}], start_at_operation_time=mark, max_await_time_ms=100) as w:
                    while last[0] is None or not got[kind] or got[kind][-1] < last[0]:
                        e = w.try_next()
                        if e:
                            got[kind].append(e["fullDocument"]["n"])
                        elif stop.is_set():
                            break
            else:
                q = k.app.cap.find({}, cursor_type=pymongo.CursorType.TAILABLE_AWAIT).max_await_time_ms(100)
                while q.alive and (last[0] is None or not got[kind] or got[kind][-1] < last[0]):
                    for x in q:
                        got[kind].append(x["n"])
                    if stop.is_set():
                        break
        except PyMongoError as e:
            got[kind].append(f"{getattr(e, 'code', '')} {str(e)[:200]}")

    readers = [threading.Thread(target=follow, args=(k,), daemon=True) for k in got]
    for t in readers:
        t.start()
    n, end = 0, time.time() + 60
    while time.time() < end and (log.find_one(sort=[("$natural", 1)])["ts"] <= mark or n < 400):
        for _ in range(10):
            c.app.c.insert_one({"n": n, "p": "z" * 100_000})
            c.app.cap.insert_one({"n": n, "p": "z" * 1000})
            n += 1
        c.app.c.delete_many({"n": {"$lt": n - 50}})
    for _ in range(3000):  # small ones, to run past everything in the capped collection
        c.app.cap.insert_one({"n": n, "p": "z" * 1000})
        n += 1
    c.app.c.insert_one({"n": n})
    c.app.cap.insert_one({"n": n})
    last[0] = n
    if log.find_one(sort=[("$natural", 1)])["ts"] <= mark:
        return ["the log grows past its size and never forgets"]
    for t in readers:
        t.join(15)
    stop.set()
    for kind, have in got.items():
        wrong = [x for x in have if not isinstance(x, int)]
        have = [x for x in have if isinstance(x, int)]
        if kind == "stream" and (wrong or have[-1:] != [n] or any(b <= a for a, b in zip(have, have[1:])) or set(range(400)) - set(have)):
            bad.append(f"the stream that kept up: {len(have)} events, last {have[-1:]}, of {n}: {wrong}, {sorted(set(range(400)) - set(have))[:5]} missing")
        if kind == "capped" and (odd := [w for w in wrong if not w.startswith("136 ")]):   # CappedPositionLost is the one way to be told
            bad.append(f"the tailable cursor ended with another error: {odd[:2]}")
        if kind == "capped" and not wrong and have != sorted({*range(-10, n + 1)}):
            bad.append(f"the tailable cursor skipped without a word: {sorted({*range(-10, n + 1)} - set(have))[:8]} missing, {len(have)} read")

    said = {}
    for name, (db, coll, cur) in slow.items():
        r, seen = s.raw({"getMore": cur["id"], "collection": coll, "batchSize": 1000}, db), "-"
        if r.get("ok"):
            seen = [str(x.get("n", x.get("ts", (x.get("fullDocument") or {}).get("n"))))[:40] for x in r["cursor"]["nextBatch"][:3]]
        said[name] = (r.get("code"), r.get("codeName"), sorted(r.get("errorLabels", [])), seen)
    for how in {"resumeAfter": token}, {"startAfter": token}, {"startAtOperationTime": mark}:
        r, seen = s.raw({"aggregate": "c", "pipeline": [{"$changeStream": how}], "cursor": {}}, "app"), "-"
        for _ in range(5):  # it may only find out when it reads
            if r.get("ok"):
                seen = [(x["operationType"], str(x["documentKey"]["_id"])[-6:]) for x in r["cursor"].get("firstBatch", r["cursor"].get("nextBatch"))[:3]]
                if seen:
                    break
                r = s.raw({"getMore": r["cursor"]["id"], "collection": "c", "maxTimeMS": 500}, "app")
        said[f"a stream opened with {next(iter(how))}"] = (r.get("code"), r.get("codeName"), sorted(r.get("errorLabels", [])), seen)
    for name, (code, *_, labels, seen) in said.items():
        want = 286 if "opened" in name else 136
        if code != want or labels != (["NonResumableChangeStreamError"] if want == 286 else []):
            bad.append(f"{name}: " + (f"no error, goes on with {seen}" if code is None else f"error {code} {labels}") + f", where MongoDB says {want}")
    return bad


@test("Change streams")
def a_short_wait_does_not_end_work(cx):
    """maxAwaitTimeMS says how long to wait when there is nothing. While there is something to do, a cursor that waits takes the time it needs, at a router too."""
    from shards import two_shards
    rs, one, bad = cx.sharded(args=["--setParameter", "enableTestCommands=1"]), cx.set(1), []
    c = rs.client()
    two_shards(rs, c, "app.s")
    c.app.s.insert_many([{"_id": i, "k": i} for i in range(-20, 30)])
    slow = {"configureFailPoint": "failCommand", "mode": "alwaysOn", "data": {"failCommands": ["find", "aggregate"], "blockConnection": True, "blockTimeMS": 10}}
    with c.app.s.watch(full_document="updateLookup", max_await_time_ms=50) as w:
        w.try_next()
        [admin(s.primary(), slow) for s in rs.sets[:2]]
        c.app.s.update_many({}, {"$set": {"v": 1}})
        got, end = [], time.time() + 20
        try:
            while len(got) < 50 and time.time() < end:
                got += [e["fullDocument"] for e in [w.try_next()] if e]
        except PyMongoError as e:
            bad.append(f"the stream: {e}"[:200])
        [admin(s.primary(), {**slow, "mode": "off"}) for s in rs.sets[:2]]
    if not bad and sorted(d["_id"] for d in got if d["v"] == 1) != list(range(-20, 30)):
        bad.append(f"the stream: {len(got)} events, {got[:3]}")
    no = {"$expr": {"$eq": [{"$sum": {"$map": {"input": {"$range": [0, 200]}, "in": "$$this"}}}, "$i"]}}
    for where, d in ("router", rs.routers[0].client().app), ("member", one.client().app):
        d.create_collection("cap", capped=True, size=1 << 24)
        d.cap.insert_many([{"i": -i} for i in range(20000)])
        cur = d.command({"find": "cap", "filter": {"$or": [{"i": 0}, {"last": 1}, no]}, "tailable": True, "awaitData": True, "batchSize": 1})["cursor"]
        try:
            more = lambda: d.command({"getMore": cur["id"], "collection": "cap", "maxTimeMS": 1})["cursor"]["nextBatch"]
            seen = more()
            d.cap.insert_one({"last": 1})
            end = time.time() + 5
            while not seen and time.time() < end:
                seen += more()
            if [x.get("last") for x in seen] != [1]:
                bad.append(f"the tailable cursor at a {where}: {seen[:3]}")
        except PyMongoError as e:
            bad.append(f"the tailable cursor at a {where}: {e}"[:200])
    return bad


@test("Change streams")
def the_last_event_of_two_shards(cx):
    """Both shards of an idle cluster have their last event at the same cluster time. A stream over them must give both at once, and not ask the shards without end."""
    from shards import two_shards
    theirs = os.path.isdir(cx.binary)
    rs, bad = cx.sharded(args=["--setParameter", "periodicNoopIntervalSecs=1"] if theirs else []), []
    c = rs.client()
    two_shards(rs, c, "app.s")
    c.app.s.insert_many([{"_id": i, "k": i} for i in range(-50, 50)])
    on = [s.primary().client() for s in rs.sets]
    asked = lambda: sum(x.admin.command("serverStatus")["opcounters"]["command"] for x in on)
    written = lambda: sum(x.local["oplog.rs"].count_documents({"op": "n"}) for x in on)
    a, w, slowest = asked(), written(), 0
    for n in range(10):
        with c.app.s.watch(max_await_time_ms=200) as s:
            s.try_next()
            time.sleep(1.02 - time.time() % 1)  # the times of a new second begin with 1 on both
            c.app.s.update_many({}, {"$inc": {"v": 1}})
            got, t0 = 0, time.time()
            while got < 100 and time.time() - t0 < 3:
                got += s.try_next() is not None
            took = time.time() - t0
        slowest = max(slowest, took)
        if got < 100 or took > 1 and not theirs:
            bad.append(f"update {n}: {got} of 100 events after {took:.1f} s")
    a, w = asked() - a, written() - w
    cx.note.append(f"{a} commands and {w} empty writes at the shards, {slowest * 1000:.0f} ms at most")
    return bad + ([cx.note[-1]] if (a > 400 or w > 100) and not theirs else [])


@test("Change streams")
def who_waits_does_no_work(cx):
    """Streams and tailable cursors wait at every member of a set and at a router, also for a shard that has lost its majority. None of the servers may be busy meanwhile."""
    from shards import two_shards

    def used(p):
        with open(f"/proc/{p.process.pid}/stat") as f:
            return sum(map(int, f.read().rsplit(")", 1)[1].split()[11:13])) / os.sysconf("SC_CLK_TCK")

    def busy(what, servers, waits):
        ts = [threading.Thread(target=w) for w in waits]
        [t.start() for t in ts]
        time.sleep(0.5)
        a = [used(p) for p in servers]
        time.sleep(2)
        a = [(used(p) - x) / 2 for p, x in zip(servers, a)]
        [t.join() for t in ts]
        cx.note.append(f"{what}: {max(a):.2f} processors")
        if max(a) > 0.25:
            bad.append(f"{what}: {[round(x, 2) for x in a]} processors")
    one, rs, bad = cx.set(3), cx.sharded(members=3), []
    c, m = rs.client(w="majority"), one.client(w=3)
    m.app.create_collection("cap", capped=True, size=1 << 20)
    m.app.cap.insert_one({})
    two_shards(rs, c, "app.cap")
    c.app.cap.insert_many([{"_id": k, "k": k} for k in (-1, 1)])

    def stream(at):
        s = at.app.cap.watch(max_await_time_ms=3000)
        s.try_next()
        return s.try_next
    ends = [p.client() for p in one.servers]
    tail = lambda at, name="cap": lambda: list(at.app[name].find({}, cursor_type=pymongo.CursorType.TAILABLE_AWAIT).max_await_time_ms(3000))
    busy("streams", one.servers, [stream(x) for x in ends])
    busy("tailable cursors", one.servers, [tail(x) for x in ends])
    for how in "primary", "secondary":
        busy(f"a router with {how} reads", rs.servers, [stream(rs.routers[0].client(readPreference=how))])
    c.app.create_collection("log", capped=True, size=1 << 20)
    c.app.log.insert_one({})
    t0 = time.time()
    busy("a router's tailable cursor", rs.servers, [tail(rs.routers[0].client(), "log")])
    if time.time() - t0 > 5:
        bad.append(f"a tailable cursor at a router waited {time.time() - t0:.1f} s instead of 3")
    # what happens on one shard has to wait for the other, which can't confirm anything
    on = int(c.config.chunks.find_one({"min": {"k": 0}})["shard"][-1])
    s, off = stream(rs.routers[0].client()), rs.sets[1 - on].secondaries()
    [p.pause() for p in off]
    c.app.cap.with_options(write_concern=WriteConcern(1)).update_one({"_id": 1, "k": 1}, {"$set": {"v": 1}})
    busy("a shard without a majority", [p for p in rs.servers if p not in off], [s])
    [p.resume() for p in off]
    end = time.time() + 20
    while not (e := s()) and time.time() < end:
        pass
    return bad + ([] if e else ["the event that had to wait never came"])


# ---- waiting for transactions
@test("Transactions")
def writes_wait_for_transactions(cx):
    """Writes that have changed something already come upon what a transaction holds. The command that ends the transaction must get
    through at once, on whatever connection, and also when hundreds wait."""
    rs = cx.set(1)
    each = 20
    cs = [rs.client(maxPoolSize=1) for _ in range(2 * each)]
    cs[0].app.w.insert_many([{"_id": i, "v": 0} for i in range(each * 10)])
    for c in cs:
        c.admin.command("ping")
    bad, end = [], time.time() + cx.seconds
    kinds = itertools.cycle(["insert", "many", "several", "crowd"])
    want = 0
    while time.time() < end and not bad:
        kind, open_ = next(kinds), []
        for i in range(each):
            s = cs[i].start_session()
            s.start_transaction()
            cs[i].app.w.insert_one({"_id": f"{kind}{i}"}, session=s)
            cs[i].app.w.update_one({"_id": i * 10 + 5}, {"$inc": {"v": 1}}, session=s)
            open_.append(s)
            want += 1

        def go(i):
            c = cs[each + i % each] if kind != "crowd" else rs.client(maxPoolSize=1)
            try:
                if kind == "insert":
                    c.app.w.insert_many([{"_id": f"before{i}"}, {"_id": f"{kind}{i}"}])
                elif kind == "many":
                    c.app.w.update_many({"_id": {"$gte": i * 10, "$lt": i * 10 + 10}}, {"$inc": {"v": 1}})
                elif kind == "several":
                    c.app.command({"update": "w", "updates": [{"q": {"_id": i * 10 + k}, "u": {"$inc": {"v": 1}}} for k in (4, 5)]})
                else:
                    c.app.w.update_one({"_id": 5}, {"$inc": {"v": 1}})
                    c.close()
            except pymongo.errors.BulkWriteError as e:
                if kind != "insert" or e.details["writeErrors"][0]["code"] != 11000:
                    bad.append(f"{kind}: {e}")
        n = 200 if kind == "crowd" else each
        want += {"insert": 0, "many": each * 10, "several": each * 2, "crowd": n}[kind]
        ts = [threading.Thread(target=go, args=(i,)) for i in range(n)]
        [t.start() for t in ts]
        time.sleep(0.4)
        t0 = time.time()
        # reads all, so that it needs a thread of its own
        list(cs[0].app.w.aggregate([{"$lookup": {"from": "w", "localField": "no", "foreignField": "none", "as": "a"}}, {"$count": "n"}], session=open_[0]))
        [s.commit_transaction() for s in open_]
        [t.join() for t in ts]
        if time.time() - t0 > 10:
            bad.append(f"{kind}: {time.time() - t0:.0f} s until all could go on")
        cs[0].app.w.delete_many({"_id": {"$type": "string"}})
    got = sum(d["v"] for d in cs[0].app.w.find())
    return bad + ([f"counted {got}, not {want}"] if got != want and not bad else [])


# ---- transactions over several shards
def move(cx, rs):
    """Moves a random piece of a collection to the other shard."""
    try:
        c = rs.routers[0].client()
        n = cx.R.choice(load.LISTS + ["app.bank", "other.ledger"])
        k = cx.R.choice(list(c.config.chunks.find({"uuid": c.config.collections.find_one({"_id": n})["uuid"]})))
        rs.admin({"moveChunk": n, "bounds": [k["min"], k["max"]], "to": "shard1" if k["shard"] == "shard0" else "shard0"})
        cx.moved = getattr(cx, "moved", 0) + 1
    except PyMongoError as e:
        if getattr(e, "code", None) not in load.TROUBLE | {None, 96, 117, 46, 63, 13388, 150, 70, 133, 236, 334}:
            raise


@test("Change streams")
def updates_get_their_documents_together(cx):
    """A stream with updateLookup over several shards asks for the documents of many updates at once. Each event must get the document of its own key as it is now, whatever happens to the batch."""
    rs, bad = cx.sharded(), []
    c = rs.client()
    now = lambda: Timestamp((t := c.admin.command("ping")["operationTime"]).time, t.inc + 1)
    en = {"locale": "en", "strength": 1}
    c.app.create_collection("alike", collation=en)
    c.app.create_collection("alone", collation=en)
    c.app.alike.create_index("k", collation={"locale": "simple"})
    for n, k, o in ("app.s", 0, {}), ("app.t", 0, {}), ("app.gone", 0, {}), ("app.alike", "a", {"collation": {"locale": "simple"}}):
        rs.admin({"shardCollection": n, "key": {"k": 1}, **o})
        rs.admin({"split": n, "middle": {"k": k}})
        at = c.config.chunks.find_one({"uuid": c.config.collections.find_one({"_id": n})["uuid"]})["shard"]
        rs.admin({"moveChunk": n, "find": {"k": k}, "to": "shard1" if at == "shard0" else "shard0"})
    c.app.s.insert_many([{"_id": i, "k": i, "p": "x" * (300_000 if abs(i) > 250 else 10)} for i in range(-325, 325)])
    c.app.t.insert_many([{"_id": i % 50, "k": i, "own": i} for i in range(-50, 50)] + [{"_id": "big", "k": 7, "p": "x" * 3_000_000}])
    c.app.gone.insert_many([{"_id": i, "k": i} for i in range(-20, 20)])
    c.app.alike.insert_many([{"_id": x, "k": x} for x in "xXaAbB"])
    c.app.alone.insert_many([{"_id": x} for x in "xyz"])

    def read(at, most=None, **o):
        got, end = [], time.time() + 60
        with at.watch(full_document="updateLookup", max_await_time_ms=100, **o) as w:
            while time.time() < end and len(got) < (most or 10**9) and not (got and got[-1]["ns"]["coll"] == "end"):
                got += [e for e in [w.try_next()] if e]
        return got
    since, on = now(), [s.primary().client().app for s in rs.sets[:2]]
    c.app.s.update_many({"k": {"$gte": -250, "$lt": 250}}, {"$set": {"v": 1}})
    c.app.end.insert_one({})
    [d.command("profile", 2) for d in on]
    got = read(c.app, start_at_operation_time=since)
    [d.command("profile", 0) for d in on]
    finds = sum(d.system.profile.count_documents({"op": {"$in": ["query", "command"]}, "ns": "app.s"}) for d in on)
    cx.note.append(f"{finds} questions for {len(got) - 1} events")
    if len(got) != 501 or not os.path.isdir(cx.binary) and finds > 30:
        bad.append(cx.note[-1])

    since = now()
    small = {"k": {"$gte": -250, "$lte": 250}}
    [c.app.s.update_many(q, {"$set": {"v": 2}}) for q in (small, {"$nor": [small]})]  # then come more of 300 kB than one answer holds
    [c.app.t.update_one({"k": 7, "_id": "big"}, {"$inc": {"v": 1}}) for _ in range(40)]
    for i in range(-50, 50):
        for at in (c.app.s, c.app.t) if i % 3 else (c.app.t, c.app.s):
            at.update_one({"k": i, "_id": i if at.name == "s" else i % 50}, {"$inc": {"v": 1}})
    c.app.alike.update_many({}, {"$set": {"v": 1}})
    c.app.alone.update_many({}, {"$set": {"v": 1}})
    c.app.alone.delete_many({"_id": {"$in": ["x", "y"]}})
    c.app.alone.insert_one({"_id": "X"})
    c.app.gone.update_many({}, {"$set": {"v": 1}})
    c.app.gone.drop()
    c.app.t.delete_many({"k": {"$gt": 40}})
    c.app.t.update_many({}, {"$set": {"last": 1}})
    c.app.end.insert_one({})
    want = {(n, d.get("k"), d["_id"]): d for n in ("s", "t", "alike", "alone") for d in c.app[n].find()}
    want["alone", None, "x"] = {"_id": "X"}  # to this collection it is the same

    def judge(what, got):
        ups = [e for e in got if e["operationType"] == "update"]
        wrong = [e for e in ups if e["fullDocument"] != want.get((e["ns"]["coll"], e["documentKey"].get("k"), e["documentKey"]["_id"]))]
        if wrong or got[-1]["ns"]["coll"] != "end":
            bad.append(f"{what}: {len(wrong)} of {len(ups)} updates have another document, {[(e['ns'], e['documentKey'], str(e['fullDocument'])[:80]) for e in wrong[:3]]}, the last event {str(got[-1])[:200]}")
    story = read(c.app, start_at_operation_time=since)
    judge("all", story)
    cx.note.append(f"{len(story)} events")
    if len(story) != 650 + 40 + 200 + 6 + 3 + 3 + 40 + 2 + 9 + 91 + 1:
        bad.append(cx.note[-1])
    for at in [cx.R.randrange(len(story) - 1) for _ in range(5)]:
        rest = read(c.app, resume_after=story[at]["_id"])
        if [e["_id"] for e in rest] != [e["_id"] for e in story[at + 1:]]:
            bad.append(f"resumed after event {at}: {len(rest)} events")
        judge(f"resumed after event {at}", rest)
    stop = threading.Event()

    def moves():
        while not stop.is_set():
            for to in "shard0", "shard1":
                try:
                    rs.admin({"moveChunk": "app.s", "find": {"k": 1}, "to": to})
                except PyMongoError:
                    pass  # it is there, or being cleaned
    t = threading.Thread(target=moves)
    t.start()
    for _ in range(3):
        judge("while pieces move", again := read(c.app, start_at_operation_time=since))
        if [e["_id"] for e in again] != [e["_id"] for e in story]:
            bad.append(f"while pieces move: {len(again)} events")
    stop.set()
    t.join()
    return bad


# ---- waiting for transactions
@test("Transactions")
def writes_wait_for_transactions(cx):
    """Writes that have changed something already come upon what a transaction holds. The command that ends the transaction must get
    through at once, on whatever connection, and also when hundreds wait."""
    rs = cx.set(1)
    each = 20
    cs = [rs.client(maxPoolSize=1) for _ in range(2 * each)]
    cs[0].app.w.insert_many([{"_id": i, "v": 0} for i in range(each * 10)])
    for c in cs:
        c.admin.command("ping")
    bad, end = [], time.time() + cx.seconds
    kinds = itertools.cycle(["insert", "many", "several", "crowd"])
    want = 0
    while time.time() < end and not bad:
        kind, open_ = next(kinds), []
        for i in range(each):
            s = cs[i].start_session()
            s.start_transaction()
            cs[i].app.w.insert_one({"_id": f"{kind}{i}"}, session=s)
            cs[i].app.w.update_one({"_id": i * 10 + 5}, {"$inc": {"v": 1}}, session=s)
            open_.append(s)
            want += 1

        def go(i):
            c = cs[each + i % each] if kind != "crowd" else rs.client(maxPoolSize=1)
            try:
                if kind == "insert":
                    c.app.w.insert_many([{"_id": f"before{i}"}, {"_id": f"{kind}{i}"}])
                elif kind == "many":
                    c.app.w.update_many({"_id": {"$gte": i * 10, "$lt": i * 10 + 10}}, {"$inc": {"v": 1}})
                elif kind == "several":
                    c.app.command({"update": "w", "updates": [{"q": {"_id": i * 10 + k}, "u": {"$inc": {"v": 1}}} for k in (4, 5)]})
                else:
                    c.app.w.update_one({"_id": 5}, {"$inc": {"v": 1}})
                    c.close()
            except pymongo.errors.BulkWriteError as e:
                if kind != "insert" or e.details["writeErrors"][0]["code"] != 11000:
                    bad.append(f"{kind}: {e}")
        n = 200 if kind == "crowd" else each
        want += {"insert": 0, "many": each * 10, "several": each * 2, "crowd": n}[kind]
        ts = [threading.Thread(target=go, args=(i,)) for i in range(n)]
        [t.start() for t in ts]
        time.sleep(0.4)
        t0 = time.time()
        # reads all, so that it needs a thread of its own
        list(cs[0].app.w.aggregate([{"$lookup": {"from": "w", "localField": "no", "foreignField": "none", "as": "a"}}, {"$count": "n"}], session=open_[0]))
        [s.commit_transaction() for s in open_]
        [t.join() for t in ts]
        if time.time() - t0 > 10:
            bad.append(f"{kind}: {time.time() - t0:.0f} s until all could go on")
        cs[0].app.w.delete_many({"_id": {"$type": "string"}})
    got = sum(d["v"] for d in cs[0].app.w.find())
    return bad + ([f"counted {got}, not {want}"] if got != want and not bad else [])


# ---- transactions over several shards
def move(cx, rs):
    """Moves a random piece of a collection to the other shard."""
    try:
        c = rs.routers[0].client()
        n = cx.R.choice(load.LISTS + ["app.bank", "other.ledger"])
        k = cx.R.choice(list(c.config.chunks.find({"uuid": c.config.collections.find_one({"_id": n})["uuid"]})))
        rs.admin({"moveChunk": n, "bounds": [k["min"], k["max"]], "to": "shard1" if k["shard"] == "shard0" else "shard0"})
        cx.moved = getattr(cx, "moved", 0) + 1
    except PyMongoError as e:
        if getattr(e, "code", None) not in load.TROUBLE | {None, 96, 117, 46, 63, 13388, 150, 70, 133, 236, 334}:
            raise


@test("Sharding")
def transactions_over_shards(cx):
    return cx.storm(cx.sharded(), watch=3, ledger_audit=True)


@test("Sharding")
def pieces_move_among_transactions(cx):
    bad = cx.storm(cx.sharded(), lambda rs: move(cx, rs), watch=3, every=(0.1, 0.5))
    cx.note.append(f"{getattr(cx, 'moved', 0)} pieces moved")
    return bad + ([] if getattr(cx, "moved", 0) else ["no piece was moved"])


@test("Sharding")
def shards_and_routers_die(cx):
    """Any shard, the config server or a router is killed or loses power, also in the middle of a commit over both shards."""
    def trouble(rs):
        s = cx.R.choice(rs.sets[0].servers + rs.sets[1].servers + rs.servers)
        if s.disk and cx.R.random() < 0.7:
            s.power_cut(cx.R)
        else:
            s.kill()
        bad, t = [], None
        if cx.R.random() < 0.4:
            def go():
                try:
                    move(cx, rs)
                except Exception as e:
                    bad.append(e)
            t = threading.Thread(target=go)  # it waits for whoever is down
            t.start()
            time.sleep(cx.R.random() * 0.5)
        s.start()
        if t:
            t.join()
        if bad:
            raise bad[0]
    return cx.storm(cx.sharded(disk_mb=1500), trouble, watch=3, every=(0.5, 2), processes=2)
