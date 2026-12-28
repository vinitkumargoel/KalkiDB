"""Collections that were large and are nearly empty: scans pass over the places of what is gone, and must miss nothing.
python3 tests/drained.py SERVER PORT [SECONDS [SEED [OLDER SERVER]]]

Random inserts, updates and deletes (whole ranges, all but every n-th, the front, the back) on a plain, a clustered and a capped
collection of a replica set of one, beside a client that writes to them all the time. Scans both ways, in batches, in snapshots
and in transactions, counts, groups, samples and tailable cursors must find what a model holds and what an index finds, also after
compact, kills and restarts. With an older server the same commands go to both, and the natural order must be the same."""
import os, random, shutil, signal, subprocess, sys, tempfile, threading, time
from pymongo import MongoClient, ASCENDING
from pymongo.cursor import CursorType
from pymongo.errors import OperationFailure, PyMongoError

server, port = sys.argv[1], int(sys.argv[2])
seconds = float(sys.argv[3]) if len(sys.argv) > 3 else 60
seed = int(sys.argv[4]) if len(sys.argv) > 4 else random.randrange(10**6)
older = sys.argv[5] if len(sys.argv) > 5 else None
R = random.Random(seed)
root = tempfile.mkdtemp(prefix="drained-")
KINDS = ["plain", "clustered", "capped"]


class Server:
    def __init__(s, program, port):
        s.program, s.port, s.dir = program, port, f"{root}/{port}"
        os.mkdir(s.dir)
        s.start()
        s.c.admin.command("replSetInitiate", {"_id": "rs", "members": [{"_id": 0, "host": f"127.0.0.1:{port}"}]})
        s.wait()
        s.c.t.create_collection("clustered", clusteredIndex={"key": {"_id": 1}, "unique": True})
        s.c.t.create_collection("capped", capped=True, size=1 << 20, max=3000)
        for k in KINDS:
            s.c.t[k].create_index("k")

    def start(s):
        s.p = subprocess.Popen([s.program, "--dbpath", s.dir, "--port", str(s.port), "--replSet", "rs", "--dashboard", "off"], stdout=open(f"{s.dir}.log", "ab"), stderr=subprocess.STDOUT)
        s.connect()

    def connect(s):
        s.c = MongoClient("127.0.0.1", s.port, directConnection=True, serverSelectionTimeoutMS=60000, retryWrites=False)

    def wait(s):
        end = time.time() + 60
        while not s.c.admin.command("hello").get("isWritablePrimary"):
            assert time.time() < end, "no primary"
            time.sleep(0.02)
        s.c.close()
        s.connect()  # the client thinks that it still has no primary

    def again(s, kill):
        s.c.close()
        s.p.send_signal(signal.SIGKILL if kill else signal.SIGTERM)
        s.p.wait(60)
        s.start()
        s.wait()


servers = []
stop, broken = threading.Event(), []


def noise():
    """Writes documents that the checks leave out (n is -1), in all the gaps there are."""
    r = random.Random(seed + 1)
    s = servers[0]
    c = MongoClient("127.0.0.1", s.port, directConnection=True, retryWrites=False)
    i = 0
    while not stop.is_set():
        try:
            for k in KINDS[:2]:
                ids = [f"x{i}-{j}" for j in range(r.choice([1, 5, 300]))]
                i += 1
                c.t[k].insert_many([{"_id": x, "n": -1, "k": -1} for x in ids])
                c.t[k].update_many({"_id": {"$in": ids[::2]}}, {"$set": {"p": "y" * r.randrange(300)}})
                c.t[k].delete_many({"_id": {"$in": ids}} if r.random() < 0.9 else {"n": -1})
            time.sleep(0.005)
        except PyMongoError:
            time.sleep(0.05)  # it is being started again
        except Exception as e:
            broken.append(e)
            return
    c.close()


REAL = {"n": {"$gte": 0}}
checks = 0


def same(what, got, want):
    global checks
    checks += 1
    if got != want:
        extra, lacks = [x for x in got if x not in want][:5], [x for x in want if x not in got][:5]
        raise SystemExit(f"FAILED, seed {seed}: {what}: {len(got)} found, {len(want)} wanted; too many: {extra}, missing: {lacks}, order: {sorted(got) == sorted(want)}")


def ids(cur):
    return [d["_id"] for d in cur]


def check(s, kind, model, quiet):
    c = s.c.t[kind]
    want = sorted(model)
    there = ids(c.find(REAL).batch_size(R.choice([50, 700, 5000])))
    back = ids(c.find(REAL).sort("$natural", -1).batch_size(R.choice([50, 700, 5000])))
    same(f"{kind}: scan", sorted(there), want)
    same(f"{kind}: scan back", back, there[::-1])
    same(f"{kind}: index", sorted(ids(c.find({**REAL, "k": {"$gte": 0}}).hint([("k", ASCENDING)]))), want)
    if there:
        n = R.randrange(1, 4)
        same(f"{kind}: first", ids(c.find(REAL).limit(n)), there[:n])
        x = R.choice(there)
        same(f"{kind}: one", ids(c.find({"n": model[x]})), [i for i in there if model[i] == model[x]])
    same(f"{kind}: count", [c.count_documents(REAL), len(ids(c.find({"$expr": {"$gte": ["$n", 0]}})))], [len(want)] * 2)
    same(f"{kind}: group", list(c.aggregate([{"$match": REAL}, {"$group": {"_id": None, "n": {"$sum": 1}, "s": {"$sum": "$n"}}}])), [{"_id": None, "n": len(want), "s": sum(model.values())}] if want else [])
    if quiet:
        same(f"{kind}: sample", sorted(ids(c.aggregate([{"$sample": {"size": 10**6}}]))), want)
        some = ids(c.aggregate([{"$sample": {"size": 3}}]))
        same(f"{kind}: small sample", [len(set(some)), [x for x in some if x not in model]], [min(3, len(want)), []])
    if kind == "capped":
        return there  # transactions may not write to it
    with s.c.start_session() as t, t.start_transaction():
        new = {f"t{i}": i for i in range(R.choice([0, 3, 200]))}
        if new:
            c.insert_many([{"_id": x, "n": n, "k": 1} for x, n in new.items()], session=t)
        gone = set(R.sample(want, min(len(want), R.choice([0, 1, 50]))))
        if gone:
            try:
                c.delete_many({"_id": {"$in": list(gone)}}, session=t)
            except PyMongoError:
                t.abort_transaction()
                return there
        mine = [x for x in there if x not in gone]
        if kind != "clustered":
            same(f"{kind}: in a transaction", ids(c.find(REAL, session=t).batch_size(R.choice([90, 5000]))), mine + list(new))
            same(f"{kind}: in a transaction, back", ids(c.find(REAL, session=t).sort("$natural", -1)), (mine + list(new))[::-1])
        else:
            same(f"{kind}: in a transaction", sorted(ids(c.find(REAL, session=t))), sorted(mine + list(new)))
        t.abort_transaction()
    return there


def change(kind, model, next_id):
    """The same change for all servers: a function, and the model after it."""
    how = R.choice(["add", "add", "many", "range", "spread", "front", "back", "most", "grow", "all"] if model else ["add", "many"])
    if kind == "capped" and how not in ("add", "many", "all", "grow"):
        how = "add"
    all_ids = sorted(model, key=lambda x: int(x[1:]))
    if how in ("add", "many"):
        n = R.choice([1, 40, 700]) if how == "add" else R.choice([3000, 12000])
        new = {f"a{next_id + i}": R.randrange(1000) for i in range(n)}
        after = {**model, **new}
        if kind == "capped":
            after = dict(list(after.items())[-3000:])
        docs = [{"_id": x, "n": v, "k": v, "p": "z" * (v % 50)} for x, v in new.items()]
        return lambda c: c.insert_many(docs), after, next_id + n
    if how == "grow":
        some = R.sample(all_ids, min(len(all_ids), 300))
        size = 0 if kind == "capped" else R.randrange(400)
        return lambda c: c.update_many({"_id": {"$in": some}}, {"$set": {"p": "w" * size}}), model, next_id
    n = len(all_ids)
    a = R.randrange(n)
    step = R.choice([2, 70, 300, 1000])
    keep = {"range": lambda i: not a <= i < a + n // 2, "spread": lambda i: i % step == 0, "front": lambda i: i >= n - 1 - n // 50, "back": lambda i: i <= n // 50, "most": lambda i: i in (a, a + 1), "all": lambda i: False}[how]
    kept = [x for i, x in enumerate(all_ids) if keep(i)]
    gone = [x for i, x in enumerate(all_ids) if not keep(i)]

    def go(c):
        for i in range(0, len(gone), 5000):
            c.delete_many({"_id": {"$in": gone[i:i + 5000]}})
    return go, {x: model[x] for x in all_ids if x in set(kept)}, next_id


def run():
    models, next_id, end, rounds = {k: {} for k in KINDS}, 0, time.time() + seconds, 0
    while time.time() < end:
        rounds += 1
        assert not broken, broken
        kind = R.choice(["plain", "plain", "clustered", "capped"])
        s = servers[0]
        c = s.c.t[kind]
        before = models[kind]
        # a cursor and a snapshot from before the change
        cur = c.find(REAL).batch_size(R.choice([30, 600])).sort("$natural", R.choice([1, -1]))
        seen = [next(cur)["_id"]] if before else []
        snap = s.c.start_session(snapshot=True) if kind != "capped" and R.random() < 0.5 else None
        if snap:
            same("snapshot at first", sorted(ids(c.find(REAL, session=snap))), sorted(before))
        tail = c.find({}, cursor_type=CursorType.TAILABLE) if kind == "capped" and before else None
        if tail:
            told = ids(tail)
        go, after, next_id = change(kind, before, next_id)
        for x in servers:
            go(x.c.t[kind])
        models[kind] = after
        if before and kind != "capped":
            seen += ids(cur)
            same(f"{kind}: an open cursor gives none twice", len(set(seen)), len(seen))
            met = set(seen)
            same(f"{kind}: an open cursor misses none that stays", [x for x in before if x in after and x not in met], [])
            same(f"{kind}: an open cursor makes nothing up", [x for x in seen if x not in before and x not in after], [])
        if tail and tail.alive and all(x in after for x in told[-1:]):
            fresh = [x for x in after if x not in before]
            if list(after)[-len(fresh) - 1:][:1] == told[-1:] or not fresh:
                same("tailable", ids(tail), fresh)
        if snap:
            for way in (1, -1):
                try:
                    old = ids(c.find(REAL, session=snap).sort("$natural", way).batch_size(R.choice([90, 1000])))
                except OperationFailure as e:
                    if e.code != 239:
                        raise
                    break  # so much was written that the server no longer remembers it all
                same(f"{kind}: snapshot {way}", sorted(old), sorted(before))
            snap.end_session()
        what = R.random()
        if what < 0.08:
            for x in servers:
                x.again(what < 0.04)
        elif what < 0.12:
            for x in servers:
                x.c.t.command("compact", kind, force=True)
        quiet = older is not None
        natural = [check(x, kind, after, quiet) for x in servers]
        if len(natural) > 1:
            same(f"{kind}: natural order as in the older version", natural[0], natural[1])
    print(f"seed {seed}: {rounds} rounds, {checks} checks, all fine; documents at the end: {[len(m) for m in models.values()]}")


try:
    servers.append(Server(server, port))
    if older:
        servers.append(Server(older, port + 1))  # with nobody else writing, as the order depends on that
    else:
        thread = threading.Thread(target=noise)
        thread.start()
    run()
finally:
    stop.set()
    if not older and "thread" in globals():
        thread.join()
    for s in servers:
        s.p.kill()
        s.p.wait()
    shutil.rmtree(root, ignore_errors=True)
