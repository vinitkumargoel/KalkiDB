"""Runs the workflow engine on KalkiDB or MongoDB, breaks things meanwhile, and checks what came out against core.outcome.

python3 run.py --db kalki --topo set --runs 300 --chaos workers,database --seed 1
"""
import argparse, atexit, collections, datetime as dt, glob, json, os, random, shutil, signal, subprocess, sys, threading, time, traceback
import pymongo
from bson import Decimal128, Int64
from pymongo.errors import PyMongoError
from pymongo.read_concern import ReadConcern
from pymongo.write_concern import WriteConcern
import core
from servers import Cluster, KEEP
from worker import Worker

HERE = os.path.dirname(os.path.abspath(__file__))
a = argparse.ArgumentParser()
a.add_argument("--db", choices=["kalki", "mongo"], required=True)
a.add_argument("--topo", choices=["single", "set", "shards"], default="single")
a.add_argument("--runs", type=int, default=200)
a.add_argument("--seed", type=int, default=1)
a.add_argument("--chaos", default="", help="workers, database, freeze, stepdown, chunks, cuts (lost answers), block (nothing reaches a server), slow (comma separated)")
a.add_argument("--every", type=float, default=4, help="seconds between two faults")
a.add_argument("--rate", type=float, default=0, help="new runs per second; 0: all at once")
a.add_argument("--dir", default="/tmp/workflow")
a.add_argument("--port", type=int, default=0)
a.add_argument("--timeout", type=float, default=240)
a.add_argument("--kalkidb", default=f"{HERE}/../../../target/release/kalkidb")
a.add_argument("--mongod", default="mongod")
a.add_argument("--mongos", default="mongos")
a.add_argument("--goworker", default=f"{HERE}/worker/worker")
a.add_argument("--proxy", default=f"{HERE}/proxy/proxy")
a.add_argument("--workers", default="py,py,py,js,js,go,go")
a.add_argument("--beside", action="append", default=[], help="a program to run meanwhile, such as 'python3 boards.py {uri} --chaos'; faults go on until it ends")
a.add_argument("--keep", action="store_true", help="leave the servers running at the end")
o = a.parse_args()
chaos = set(filter(None, o.chaos.split(",")))
D = f"{o.dir}/{o.db}"
rnd = random.Random(o.seed * 7919)
problems = []
def problem(kind, **kv):
    problems.append((kind, kv))
    if len([1 for k, _ in problems if k == kind]) <= 5: print("  PROBLEM", kind, json.dumps(kv, default=str)[:700], flush=True)

if o.keep: KEEP.append(1)
cluster = Cluster(o.db, o.topo, D, o.port or (27100 if o.db == "kalki" else 27200), {"kalki": o.kalkidb, "mongo": o.mongod, "router": o.mongos}, o.proxy if chaos & {"cuts", "block", "slow"} else None)
os.makedirs(f"{D}/logs", exist_ok=True)
def end_all():
    for p in alive.values(): p.kill()
    if not o.keep: cluster.stop()
atexit.register(end_all)
signal.signal(signal.SIGTERM, lambda *_: sys.exit(3))          # so that no worker of a stopped run joins the next one
client = pymongo.MongoClient(cluster.uri, tz_aware=True, serverSelectionTimeoutMS=30000, socketTimeoutMS=30000)
db = client.get_database("wf", write_concern=WriteConcern("majority"), read_concern=ReadConcern("majority"))
stop, calm, faults, alive = threading.Event(), threading.Event(), collections.Counter(), {}
events_seen, samples = [], collections.Counter()

def again(f, *x, **kw):
    """Repeats until the database answers."""
    end = time.time() + 90
    while True:
        try: return f(*x, **kw)
        except PyMongoError as e:
            if time.time() > end or getattr(e, "code", None) in (11000,): raise
            time.sleep(0.2)

# ---- the data

defs = core.definitions(o.seed)
D_ = {d["_id"]: d for d in defs}
if o.topo == "shards":
    for c, key in {"runs": {"_id": "hashed"}, "tasks": {"_id": 1}, "events": {"_id.r": 1, "_id.s": 1}, "effects": {"r": 1}, "accounts": {"_id": 1}}.items():
        client.admin.command("shardCollection", f"wf.{c}", key=key)
    for c, at in {"tasks": "r0000%02d" % (o.runs // 4 % 100), "accounts": core.ACCOUNTS // 2}.items():
        client.admin.command("split", f"wf.{c}", middle={"_id": at})
db.defs.insert_many(defs)
db.accounts.insert_many([{"_id": i, "bal": Int64(core.START), "exact": Decimal128(f"{core.START}E-2"), "moves": 0, "applied": []} for i in range(core.ACCOUNTS)])
db.limits.insert_many([{"_id": f"wf{k}", "max": 4 + k, "holders": []} for k in range(6)])
db.tasks.create_index([("status", 1), ("prio", -1), ("at", 1)])
db.tasks.create_index([("until", 1)], partialFilterExpression={"status": "leased"})
db.tasks.create_index([("r", 1), ("n", 1)])
db.runs.create_index([("waiting", 1)])
db.runs.create_index([("status", 1), ("wf", 1), ("ver", 1)])
db.runs.create_index([("parent.r", 1)], partialFilterExpression={"depth": {"$gt": 0}})
db.effects.create_index([("r", 1), ("dir", 1)])

# ---- the services beside the workers

def service(f, pause):
    def loop():
        while not stop.is_set():
            try: f()
            except PyMongoError as e: faults[f"{f.__name__}: {type(e).__name__} {getattr(e, 'code', '')}"] += 1
            except Exception: problem("service", name=f.__name__, trace=traceback.format_exc()[-900:])
            stop.wait(pause)
    t = threading.Thread(target=loop, daemon=True); t.start(); return t

def reaper():
    n = dt.datetime.now(dt.timezone.utc)
    faults["leases taken back"] += db.tasks.update_many({"status": "leased", "until": {"$lt": n}}, {"$set": {"status": "ready", "at": n}, "$unset": {"token": "", "owner": "", "until": ""}}).modified_count
    db.limits.update_many({"holders.until": {"$lt": n}}, {"$pull": {"holders": {"until": {"$lt": n}}}})

def signaler():
    for r in db.runs.find({"waiting.0": {"$exists": True}, "status": {"$in": ["running", "failing"]}}, {"waiting": 1, "wf": 1, "mode": 1, "depth": 1}):
        for n in r["waiting"]:
            if core.signalled(r["_id"], n):
                db.tasks.update_one({"_id": f"{r['_id']}/{n}/0/signal"}, {"$setOnInsert": {"r": r["_id"], "n": n, "i": 0, "kind": "signal", "wf": r["wf"], "mode": r["mode"], "status": "ready", "at": dt.datetime.now(dt.timezone.utc), "prio": r["depth"], "fails": 0, "claims": 0}}, upsert=True)

def migrator():
    """Moves runs to the next version of their workflow while they run, if they have not come to the last step."""
    k, v = rnd.randrange(6), rnd.choice([1, 2])
    old, new = D_[f"wf{k}:{v}"], D_[f"wf{k}:{v + 1}"]
    tail, extra = old["nodes"][-1]["id"], new["nodes"][-1]["id"]
    faults["runs moved to a new version"] += db.runs.update_many({"wf": f"wf{k}", "ver": v, "status": "running", f"nodes.{tail}.s": "pending", f"nodes.{extra}": {"$exists": False}, "$expr": {"$lt": ["$rev", 6]}},
        [{"$set": {f"nodes.{extra}": {"s": "pending"}, "ver": {"$add": ["$ver", 1]}, "rev": {"$add": ["$rev", 1]}}}]).modified_count

def sampler():
    """What must hold at any moment."""
    for l in db.limits.find():
        if len(l["holders"]) > l["max"]: problem("too many at once", doc=l)
    with client.start_session(snapshot=True) as s:
        rows = list(db.accounts.aggregate([{"$group": {"_id": None, "bal": {"$sum": "$bal"}, "n": {"$sum": 1}}}], session=s))
    samples["balance"] += 1
    if rows[0]["n"] != core.ACCOUNTS: problem("accounts missing in a snapshot", rows=rows)
    # what runs of transactions leave must agree in every snapshot: the money moved only by them, and the history as long as the counter says
    with client.start_session() as s, s.start_transaction(read_concern=ReadConcern("snapshot")):
        run = next(iter(db.runs.aggregate([{"$match": {"mode": "txn", "status": {"$ne": "completed"}}}, {"$sample": {"size": 1}}], session=s)), None) if o.topo != "shards" else db.runs.find_one({"mode": "txn", "status": {"$ne": "completed"}}, session=s)
        if run:
            ev = list(db.events.find({"_id.r": run["_id"]}, session=s).sort("_id.s", 1))
            if [e["_id"]["s"] for e in ev] != list(range(1, run["seq"] + 1)): problem("half a transaction seen", run=run["_id"], seq=run["seq"], history=[e["_id"]["s"] for e in ev])
            open_ = db.tasks.count_documents({"r": run["_id"], "status": {"$in": ["ready", "leased"]}}, session=s)
            if run["inflight"] and not open_ and not db.tasks.count_documents({"r": run["_id"], "kind": "start"}, session=s): problem("a run without a next step", run=run["_id"])
            samples["transaction"] += 1

def watcher():
    """Follows every change of `runs` and `effects`, through failures, by resume tokens."""
    token = None
    pipe = [{"$match": {"ns.coll": {"$in": ["runs", "effects"]}}}]
    while not stop.is_set():
        try:
            with db.watch(pipe, resume_after=token, start_at_operation_time=None if token else start_time, max_await_time_ms=300) as cs:
                while not stop.is_set():
                    e = cs.try_next()
                    token = cs.resume_token
                    if e: events_seen.append(e)
                    if e and rnd.random() < 0.0005: break       # come back with the token
        except PyMongoError as e:
            faults[f"watcher: {type(e).__name__} {getattr(e, 'code', '')}"] += 1; stop.wait(0.3)
            if getattr(e, "code", None) in (286, 280): problem("change stream can't go on", error=str(e)[:300]); return

# ---- faults

def spawn(i, kind):
    log = f"{D}/logs/{kind}{i}.log"
    exe = {"py": [sys.executable, f"{HERE}/worker.py"], "js": ["node", f"{HERE}/worker.mjs"], "go": [o.goworker]}[kind]
    alive[i, kind] = subprocess.Popen([*exe, cluster.uri, f"{kind}{i}", log], stdout=open(f"{log}.out", "a"), stderr=subprocess.STDOUT)

def break_something():
    what = rnd.choice(sorted(chaos))
    if what in ("block", "slow", "cuts"):
        s = (cluster.primary() if rnd.random() < 0.7 else None) or rnd.choice(cluster.data)
        if what == "cuts": cluster.proxy.tell("cut", s, n := rnd.choice([30, 200, 1000])); time.sleep(rnd.uniform(1, 5)); cluster.proxy.tell("cut", s, 0); faults["answers lost for a while"] += 1; return
        cluster.proxy.tell(what, s, 60); time.sleep(rnd.uniform(1, 6)); cluster.proxy.tell("ok", s); faults[f"network: {what}"] += 1; return
    if what == "workers":
        k = rnd.choice(sorted(alive)); p = alive[k]
        if rnd.random() < 0.5: p.kill(); p.wait(); spawn(*k); faults["worker killed"] += 1
        else:
            p.send_signal(signal.SIGSTOP); time.sleep(rnd.uniform(1, 4)); p.send_signal(signal.SIGCONT); faults["worker frozen"] += 1
    elif what in ("database", "freeze"):
        pool = cluster.all()
        s = (cluster.primary() if rnd.random() < 0.6 else None) or rnd.choice(pool)
        if what == "database":
            s.kill(); time.sleep(rnd.choice([0, 0.5, 3])); s.start(); faults["database killed"] += 1
        else:
            s.signal(signal.SIGSTOP); time.sleep(rnd.uniform(0.5, 5)); s.signal(signal.SIGCONT); faults["database frozen"] += 1
    elif what == "stepdown":
        s = cluster.primary()
        if s:
            try: s.direct().admin.command("replSetStepDown", 5, secondaryCatchUpPeriodSecs=3)
            except PyMongoError: pass
            faults["primary stepped down"] += 1
    elif what == "chunks":
        c = rnd.choice(["runs", "tasks", "accounts", "events", "effects"])
        coll = client.config.collections.find_one({"_id": f"wf.{c}"})
        ch = list(client.config.chunks.find({"uuid": coll["uuid"]}))
        x = rnd.choice(ch)
        try: client.admin.command("moveChunk", f"wf.{c}", bounds=[x["min"], x["max"]], to="b" if x["shard"] == "a" else "a"); faults["chunk moved"] += 1
        except PyMongoError as e: faults[f"chunk not moved: {getattr(e, 'code', type(e).__name__)}"] += 1

def breaker():
    while not calm.wait(rnd.uniform(0.5, 1.5) * o.every):
        try: break_something()
        except Exception: problem("breaker", trace=traceback.format_exc()[-1200:])

# ---- the run

start_time = client.admin.command("ping").get("operationTime")
for i, k in enumerate(o.workers.split(",")): spawn(i, k)
threads = [service(reaper, 0.3), service(signaler, 0.1), service(migrator, 0.4), service(sampler, 0.5), threading.Thread(target=watcher, daemon=True)]
threads[-1].start()
begin = time.time()
if chaos: b = threading.Thread(target=breaker, daemon=True); b.start()
beside = [(x, subprocess.Popen(x.replace("{uri}", f"'{cluster.uri}'"), shell=True, cwd=HERE, stdout=open(f"{D}/logs/beside{i}.txt", "w"), stderr=subprocess.STDOUT)) for i, x in enumerate(o.beside)]
starter = Worker(cluster.uri, "starter", f"{D}/logs/starter.log")
for i in range(o.runs):
    again(starter.begin, f"r{i:06d}", D_[f"wf{i % 6}:{1 + (i // 6) % 2}"], "txn" if i % 2 else "cas")
    if o.rate: time.sleep(max(0, begin + i / o.rate - time.time()))
root = {"depth": 0, "status": {"$in": ["completed", "undone"]}}
finished, said = False, time.time()
while time.time() - begin < o.timeout:
    n = again(db.runs.count_documents, root)
    if n == o.runs: finished = True; break
    if time.time() - said > 30: print(f"  {time.time() - begin:.0f}s: {n} of {o.runs} done", dict(faults), flush=True); said = time.time()
    time.sleep(0.3)
took = time.time() - begin
for i, (x, p) in enumerate(beside):
    if p.wait(): problem("beside", program=x)
    print("  beside:", open(f"{D}/logs/beside{i}.txt").read()[-3500:])
calm.set()
if chaos: b.join(60)
if not finished: problem("not finished", missing=[r["_id"] + ":" + r["status"] for r in again(lambda: list(db.runs.find({"status": {"$nin": ["completed", "undone"]}}, {"status": 1}).limit(10)))], open=again(lambda: list(db.tasks.find({"status": {"$in": ["ready", "leased"]}, "kind": {"$ne": "late"}}).limit(5))))
for s in cluster.all():
    if s.p.poll() is not None: s.start()
time.sleep(4)                                                  # steps that are done twice come to their end
for p in alive.values(): p.kill()
time.sleep(1); stop.set()
for t in threads: t.join(40)

# ---- the end state

runs = {r["_id"]: r for r in again(lambda: list(db.runs.find()))}
tasks = {t["_id"]: t for t in again(lambda: list(db.tasks.find()))}
effects = {e["_id"]: e for e in again(lambda: list(db.effects.find()))}
history = collections.defaultdict(list)
for e in again(lambda: list(db.events.find())): history[e["_id"]["r"]].append(e["_id"]["s"])

def expect(rid, d, eff):
    """core.outcome, but each child with the version that it has moved to."""
    state, good, mine = {}, True, []
    for n in d["nodes"]:
        i, w = n["id"], n.get("when")
        if (n["deps"] and all(state[x] == "skipped" for x in n["deps"])) or (w and state[w["n"]] != w["is"]): state[i] = "skipped"; continue
        state[i] = "ok"
        if n["t"] in ("task", "map"):
            for k in range(core.items(rid, i) if n["t"] == "map" else 1):
                if core.breaks(rid, i, k): good = False
                else: mine.append(f"{rid}/{i}/{k}/do")
        elif n["t"] == "choice": state[i] = core.way(rid, n)
        elif n["t"] == "approval": state[i] = "yes" if core.signalled(rid, i) else "late"
        elif n["t"] == "sub":
            c = f"{rid}.{i}"
            ver = runs[c]["ver"] if c in runs else 1
            if expect(c, D_[f"{n['child']}:{ver}"], mine) != "completed": good = False
    if good: eff += mine
    return "completed" if good else "undone"

if finished:
    lasting = []
    for i in range(o.runs):
        rid = f"r{i:06d}"; r = runs.get(rid)
        if not r: problem("run lost", run=rid); continue
        want = expect(rid, D_[f"{r['wf']}:{r['ver']}"], lasting)
        if r["status"] != want: problem("wrong end", run=rid, status=r["status"], want=want)
    net = {k for k in effects if k.endswith("/do") and k[:-2] + "undo" not in effects}
    if net != set(lasting): problem("wrong effects", missing=sorted(set(lasting) - net)[:5], extra=sorted(net - set(lasting))[:5])
    for k in effects:
        if k.endswith("/undo") and k[:-4] + "do" not in effects: problem("undone but never done", effect=k)
    for r in runs.values():
        if r["status"] not in ("completed", "undone") or r["inflight"] or r["outbox"] or r["waiting"]: problem("run left open", run={k: r[k] for k in ("_id", "status", "inflight", "outbox", "waiting")})
        if sorted(history[r["_id"]]) != list(range(1, r["seq"] + 1)): problem("history has gaps", run=r["_id"], mode=r["mode"], seq=r["seq"], history=sorted(history[r["_id"]]))
    for t in tasks.values():
        if t["status"] in ("ready", "leased"): problem("step left open", task=t)
    want = collections.Counter({i: core.START for i in range(core.ACCOUNTS)}); moves = collections.Counter()
    for e in effects.values(): want[e["from"]] -= e["amt"]; want[e["to"]] += e["amt"]; moves[e["from"]] += 1; moves[e["to"]] += 1
    for acc in again(lambda: list(db.accounts.find())):
        if acc["bal"] != want[acc["_id"]] or acc["exact"].to_decimal() * 100 != want[acc["_id"]] or acc["moves"] != moves[acc["_id"]]:
            problem("wrong balance", account=acc["_id"], bal=acc["bal"], exact=acc["exact"], want=want[acc["_id"]], moves=acc["moves"], want_moves=moves[acc["_id"]])
        if len(set(acc["applied"])) != len(acc["applied"]): problem("applied twice", account=acc["_id"])

acks, errors, lost, bugs = 0, collections.Counter(), 0, collections.Counter()
for f in glob.glob(f"{D}/logs/*.log"):
    for line in open(f, errors="replace"):
        try: x = json.loads(line)
        except ValueError: continue                            # the worker was killed while it wrote
        if "ack" in x:
            acks += 1
            t, r = tasks.get(x["ack"]), runs.get(x["run"])
            if not t or t["status"] != "done" or not r or r["rev"] < x["rev"]: problem("confirmed write lost", ack=x, task=t, rev=r and r["rev"])
        elif "lost" in x: lost += 1
        elif "bug" in x: problem("worker", **{k: x[k] for k in x if k != "at"})
        elif "err" in x: errors[f"{x['w'][:2]} {x['err']} {x.get('code')} {x['msg'][:110]}"] += 1

# every change of a run adds one to `rev`: a change stream that leaves out, repeats or swaps anything shows
last, seen = {}, collections.Counter()
for e in events_seen:
    k, op = e["documentKey"]["_id"], e["operationType"]
    if e["ns"]["coll"] == "effects": seen[k] += 1; continue
    if op == "insert": rev = e["fullDocument"]["rev"]
    elif op == "replace": rev = e["fullDocument"]["rev"]
    else: rev = e["updateDescription"]["updatedFields"].get("rev")
    if k in last and rev != last[k] + 1 or k not in last and rev != 1: problem("change stream out of step", run=k, op=op, before=last.get(k), now=rev)
    last[k] = rev
for r in runs.values():
    if last.get(r["_id"]) != r["rev"]: problem("change stream missed the end", run=r["_id"], rev=r["rev"], seen=last.get(r["_id"]))
for k in effects:
    if seen[k] != 1: problem("change stream: effect", effect=k, times=seen[k])

for c in ("runs", "tasks", "effects", "events", "accounts"):
    if o.topo != "shards":
        v = again(db.command, "validate", c, full=True)
        if not v["valid"]: problem("validate", coll=c, errors=v.get("errors"))
    docs = {"runs": runs, "tasks": tasks, "effects": effects}.get(c)
    if docs is None: continue
    for field in {"runs": ["status"], "tasks": ["status", "r"], "effects": ["r"]}[c]:
        count = collections.Counter(d[field] for d in docs.values())
        for v in list(count)[:200]:
            n = again(db[c].count_documents, {field: v})
            if n != count[v]: problem("index and documents differ", coll=c, field=field, value=v, index=n, scan=count[v])

if o.topo == "set":                                            # all members hold the same
    want = None
    for s in cluster.data:
        for _ in range(100):
            try: got = s.direct().get_database("wf").command("dbHash", read_preference=pymongo.ReadPreference.SECONDARY_PREFERRED)["collections"]
            except PyMongoError as e: got = str(e)
            if want is None or got == want: break
            time.sleep(0.2)
        want = want or got
        if got != want: problem("members differ", port=s.port, got=got, want=want)

if o.keep: print("left running:", cluster.uri)
else: cluster.stop()
print(json.dumps({"db": o.db, "topo": o.topo, "seed": o.seed, "seconds": round(took, 1), "runs": len(runs), "steps": len(tasks), "acks": acks, "lost leases": lost, "changes seen": len(events_seen), "samples": samples,
    "status": collections.Counter(r["status"] for r in runs.values()), "faults": faults, "problems": collections.Counter(k for k, _ in problems)}))
for k, n in errors.most_common(14): print(f"  {n:6} {k}")
sys.stdout.flush()
for p in alive.values(): p.kill()
os._exit(1 if problems else 0)
