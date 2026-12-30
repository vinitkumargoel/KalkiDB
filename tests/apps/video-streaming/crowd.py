"""crowd.py kalkidb|mongodb [seconds] [kill|none|stepdown]: many people at once on one server, then rules that must hold.
kill: the server is killed with SIGKILL and started again every few seconds (needs the servers of servers.sh); stepdown needs 3 members.

Processes: viewers save progress from several devices and write to the capped playback log; tailing readers follow that log and add up; uploaders
write files to GridFS while the pipeline's workers take jobs; accountants pay creators in transactions; a watcher follows the change stream."""
import collections, datetime as dt, hashlib, multiprocessing as mp, os, random, signal, subprocess, sys, time
import gridfs, pymongo
from bson import Decimal128, Int64, ObjectId
from bson.son import SON
from pymongo.errors import AutoReconnect, DuplicateKeyError, OperationFailure, PyMongoError
from streaming import *

which, seconds, fault = sys.argv[1], int(sys.argv[2]) if len(sys.argv) > 2 else 20, sys.argv[3] if len(sys.argv) > 3 else "none"
PORT = {"mongodb": 27131, "kalkidb": 27231}[which]
URI = os.environ.get("URI", f"mongodb://127.0.0.1:{PORT}/?replicaSet=rs0&w=majority&serverSelectionTimeoutMS=30000")
HERE = os.path.dirname(os.path.abspath(__file__))
DATA = os.environ.get("DATA", "/tmp/video-streaming")
CAP = 400_000


def go(name, i, end, q):
    signal.signal(signal.SIGINT, signal.SIG_IGN)
    c = pymongo.MongoClient(URI, document_class=SON); r = random.Random(f"{name}{i}")
    out = collections.Counter(); kept = []
    try:
        globals()[name](c.vs_crowd, r, i, end, out, kept)
    except Exception as e:
        out[f"{name} ended: {type(e).__name__} {str(e)[:200]}"] += 1
    q.put((name, i, out, kept))


def again(f, out):
    """Repeats after errors of the connection, as an application would. All writes here may be sent twice."""
    while True:
        try: return f()
        except (AutoReconnect, pymongo.errors.ServerSelectionTimeoutError, pymongo.errors.WaitQueueTimeoutError) as e: out["reconnect"] += 1; time.sleep(.05)
        except OperationFailure as e:
            if e.has_error_label("TransientTransactionError") or e.code in (112, 11600, 11602, 10107, 189, 91): out["again"] += 1; time.sleep(.01)
            else: raise


def viewer(db, r, i, end, out, kept):
    n = 0
    best = {}
    while time.time() < end:
        n += 1
        v = f"v{r.randint(0, 5)}"; at = dt.datetime.now(dt.UTC).replace(tzinfo=None, microsecond=0) - dt.timedelta(milliseconds=r.randint(0, 900)); at = at.replace(microsecond=at.microsecond // 1000 * 1000)
        u = f"u{r.randint(0, 3)}"; pos = r.randint(0, 5000)
        c = save_progress(u, 0, v, r.choice(DEVICES), pos, 5000, at)
        again(lambda: db.command(c), out)
        best[(u, v)] = max(best.get((u, v), (at, 0)), (at, pos))
        again(lambda: put(db.playlog, {"_id": f"{i}-{n}", "w": i, "n": n, "s": r.randint(1, 9), "pad": "p" * r.randint(0, 300)}), out)
        out["views"] += 1
    kept.append(best); kept.append(n)


def put(c, d):
    try: c.insert_one(d)
    except DuplicateKeyError: pass


def tailer(db, r, i, end, out, kept):
    """Every reader must see each writer's entries in order, none twice, and none missing as long as it keeps up."""
    seen, last = collections.defaultdict(int), None
    while time.time() < end + 1.5:
        try:
            cur = db.playlog.find({}, cursor_type=pymongo.CursorType.TAILABLE_AWAIT, batch_size=r.choice([0, 5, 100])).max_await_time_ms(200)
            first = True
            while cur.alive and time.time() < end + 1.5:
                for d in cur:
                    k = seen[d["w"]]
                    if d["n"] > k + 1: out["gap at the start" if first else "gap"] += 1
                    if d["n"] <= k and not first and d["n"] != k: out["out of order"] += 1
                    seen[d["w"]] = max(k, d["n"]); out["read"] += 1
                    if time.time() > end + 1.5: break
                first = False
            out["cursor ended"] += 1; time.sleep(.02)
        except PyMongoError as e: out[f"reader: {type(e).__name__} {getattr(e, 'code', '')}"] += 1; time.sleep(.05)
    kept.append(dict(seen))


def uploader(db, r, i, end, out, kept):
    b = gridfs.GridFSBucket(db, "media", chunk_size_bytes=100_000); n = 0
    while time.time() < end:
        n += 1; d = r.randbytes(r.randint(1, 900_000)); v = f"new{i}-{n}"; fid = ObjectId()
        try:
            with b.open_upload_stream_with_id(fid, v) as g: g.write(d)
        except PyMongoError as e: out["upload failed"] += 1; continue
        def plan(s):
            jobs = plan_jobs(v, 0)
            for j in jobs: j["_id"] = f"{v}/{j['kind']}"
            db.jobs.insert_many(jobs, session=s); db.made.insert_one({"_id": v, "file": fid, "sha": hashlib.sha256(d).hexdigest()}, session=s)
        def tx():
            with db.client.start_session() as s:
                try: s.with_transaction(plan)
                except DuplicateKeyError:
                    if not db.made.find_one({"_id": v}): raise
        again(tx, out); kept.append(v); out["uploads"] += 1
        a = r.randint(0, len(d) - 1)
        def rd():
            g = b.open_download_stream(fid); g.seek(a); return g.read(200_000) == d[a:a + 200_000]
        if not again(rd, out): out["WRONG BYTES"] += 1


def worker(db, r, i, end, out, kept):
    while time.time() < end + 1:
        me = f"w{i}-{r.random()}"; now = dt.datetime.now(dt.UTC).replace(tzinfo=None)
        j = again(lambda: db.command(claim(me, now, 3)), out)["value"]
        if not j: time.sleep(.02); continue
        if r.random() < .03: out["worker died"] += 1; continue
        def fin(s):
            a, b = finish(j, me, {"by": me})
            if db.command(a, session=s)["n"]: db.command(b, session=s); db.done.insert_one({"_id": j["_id"]}, session=s); return True
        def tx():
            with db.client.start_session() as s:
                try: return s.with_transaction(fin)
                except DuplicateKeyError: out["DONE TWICE"] += 1
        if again(tx, out): out["jobs"] += 1


def accountant(db, r, i, end, out, kept):
    n = 0
    while time.time() < end:
        n += 1; key = f"{i}-{n}"; c = f"c{r.randint(0, 4)}"; x = Decimal128(f"{r.randint(1, 99999) / 1000}")
        def pay(s):
            db.ledger.insert_one({"_id": key, "c": c, "amount": x}, session=s)
            db.balance.update_one({"_id": c}, {"$inc": {"sum": x, "n": 1}}, upsert=True, session=s)
        def tx():
            with db.client.start_session() as s:
                try: s.with_transaction(pay)
                except DuplicateKeyError: pass
        again(tx, out); kept.append(key); out["payouts"] += 1


def auditor(db, r, i, end, out, kept):
    while time.time() < end:
        def look():
            with db.client.start_session(snapshot=True) as s:
                a = {d["_id"]: (d["s"], d["n"]) for d in db.ledger.aggregate([{"$group": {"_id": "$c", "s": {"$sum": "$amount"}, "n": {"$sum": 1}}}], session=s)}
                b = {d["_id"]: (d["sum"], d["n"]) for d in db.balance.find(session=s)}
                return a == b or all(a[k][1] == b[k][1] and a[k][0].to_decimal() == b[k][0].to_decimal() for k in a | b)
        out["audits"] += 1
        if not again(look, out): out["SNAPSHOT DOES NOT BALANCE"] += 1
        time.sleep(.02)


start = None


def watcher(db, r, i, end, out, kept):
    with db.ledger.watch([{"$match": {"operationType": "insert"}}], max_await_time_ms=200, start_at_operation_time=start) as s:
        kept.append("open"); quiet = 0
        while time.time() < end or quiet < 8:
            try: e = s.try_next()
            except PyMongoError as x: out[f"stream: {type(x).__name__}"] += 1; time.sleep(.1); continue
            quiet = 0 if e else quiet + 1
            if e: kept.append(e["documentKey"]["_id"])


def kill():
    if which == "mongodb":
        subprocess.run(["docker", "kill", "vs-mongo0"], capture_output=True); subprocess.run(["docker", "start", "vs-mongo0"], capture_output=True)
        return
    f = f"{DATA}/k0.pid"; pid = int(open(f).read())
    os.kill(pid, signal.SIGKILL); time.sleep(.3)
    k = os.environ.get("KALKIDB") or os.path.join(HERE, "../../../target/release/kalkidb")
    x = subprocess.Popen([k, "--dbpath", f"{DATA}/k0", "--port", str(PORT), "--replSet", "rs0", "--dashboard", "off"], stdout=open(f"{DATA}/k0.log", "a"), stderr=subprocess.STDOUT, start_new_session=True)
    open(f, "w").write(str(x.pid))


if __name__ == "__main__":
    c = pymongo.MongoClient(URI, document_class=SON); c.drop_database("vs_crowd"); db = c.vs_crowd
    db.create_collection("playlog", capped=True, size=CAP); db.command(make_indexes("jobs", ["next", "lease", "once"])); db.command(make_indexes("progress"))
    for n in ("ledger", "balance", "made", "done"): db.create_collection(n)
    start = db.command("insert", "done", documents=[{"_id": "start"}])["operationTime"]; db.done.delete_one({"_id": "start"})
    q, end = mp.Queue(), time.time() + seconds
    crew = [(n, i) for n, k in (("viewer", 8), ("tailer", 4), ("uploader", 2), ("worker", 4), ("accountant", 4), ("auditor", 1), ("watcher", 1)) for i in range(k)]
    ps = [mp.Process(target=go, args=(n, i, end, q)) for n, i in crew]
    for x in ps: x.start()
    kills = 0
    while time.time() < end - 4 and fault != "none":
        time.sleep(random.uniform(2, 4)); kills += 1
        if fault == "kill": kill()
        else:
            try: c.admin.command("replSetStepDown", 2, force=True)
            except PyMongoError: pass
    got = [q.get() for _ in ps]
    for x in ps: x.join()
    total = collections.defaultdict(collections.Counter); kept = collections.defaultdict(list)
    for n, i, o, k in got: total[n] += o; kept[n].append((i, k))
    for n, o in total.items(): print(n, dict(o))
    bad = []
    def rule(name, ok, more=""):
        if not ok: bad.append(name)
        print("ok " if ok else "BROKEN", name, "" if ok else str(more)[:600])
    paid = {k for _, ks in kept["accountant"] for k in ks}; there = {d["_id"] for d in db.ledger.find({}, {"_id": 1})}
    rule("every confirmed payout is there", paid <= there, paid - there)
    s = {d["_id"]: d for d in db.ledger.aggregate([{"$group": {"_id": "$c", "s": {"$sum": "$amount"}, "n": {"$sum": 1}}}])}
    rule("balances equal the ledger", all(s[b["_id"]]["n"] == b["n"] and s[b["_id"]]["s"].to_decimal() == b["sum"].to_decimal() for b in db.balance.find()))
    ev = kept["watcher"][0][1][1:]
    rule("change stream: every payout once", collections.Counter(ev) == collections.Counter(there), (len(ev), len(there), len(set(ev))))
    best = {}
    for _, (b, n) in kept["viewer"]:
        for k, x in b.items(): best[k] = max(best.get(k, x), x)
    pr = {(d["_id"]["u"], d["_id"]["v"]): d for d in db.progress.find()}
    rule("progress: the newest position's time won", all(pr[k]["at"] == x[0] for k, x in best.items()), [(k, x, pr.get(k)) for k, x in best.items() if pr[k]["at"] != x[0]][:2])
    end_ = {i: n for i, (b, n) in kept["viewer"]}
    log = list(db.playlog.find()); by = collections.defaultdict(list)
    for d in log: by[d["w"]].append(d["n"])
    rule("playback log: each player's last entries, in order, without a hole", all(by[i] == list(range(n - len(by[i]) + 1, n + 1)) for i, n in end_.items()), {i: (by[i][:3], by[i][-3:], n) for i, n in end_.items()})
    size = db.command("collStats", "playlog")["size"]
    rule("playback log: within its size", size <= CAP, size)
    rule("readers saw the last entry of each player", all(dict(k[0]).get(i) == n for _, k in kept["tailer"] for i, n in end_.items()), [k[0] for _, k in kept["tailer"]] + [end_])
    rule("readers: nothing out of order", not total["tailer"]["out of order"])
    done = {d["_id"] for d in db.done.find()}; jobs = list(db.jobs.find())
    rule("jobs: done once, and done means done", {j["_id"] for j in jobs if j["state"] == "done"} == done and not total["worker"]["DONE TWICE"])
    st = {j["_id"]: j for j in jobs}
    rule("jobs: none ran before what it needs", all(st[f"{j['v']}/{n}"]["state"] == "done" for j in jobs if j["state"] != "waiting" for n in STEPS[j["kind"]]))
    rule("jobs: none waits for nothing", not [j for j in jobs if j["state"] == "waiting" and all(st[f"{j['v']}/{n}"]["state"] == "done" for n in STEPS[j["kind"]])])
    b = gridfs.GridFSBucket(db, "media"); made = list(db.made.find())
    rule("every file is whole", all(hashlib.sha256(b.open_download_stream(m["file"]).read()).hexdigest() == m["sha"] for m in made) and not total["uploader"]["WRONG BYTES"])
    rule("every confirmed upload is there", {k for _, ks in kept["uploader"] for k in ks} <= {m["_id"] for m in made})
    rule("snapshots balance", not total["auditor"]["SNAPSHOT DOES NOT BALANCE"])
    rule("nothing ended early", not [k for o in total.values() for k in o if "ended:" in k], [k for o in total.values() for k in o if "ended:" in k])
    v = {n: db.command("validate", n, full=True) for n in db.list_collection_names()}
    rule("validate", all(x["valid"] for x in v.values()), {n: x["errors"] for n, x in v.items() if not x["valid"]})
    print(f"{which}, {seconds} s, {kills} times {fault}: {len(bad)} rules broken")
    sys.exit(bool(bad))
