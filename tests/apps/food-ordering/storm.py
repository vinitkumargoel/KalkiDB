"""The rush hour: nine languages place orders at once while servers fail, then every rule is checked.
usage: storm.py kalki|mongo [--members 3] [--seconds 40] [--workers 3] [--faults kill,stepdown,freeze,stop,secondary] [--langs python,go] [--keep]
       storm.py kalki|mongo --shards [--faults a,router,b,config,a]
Rules: every confirmed order is there and complete, refused ones are not; money sums to zero and equals the orders; stock equals what was sold; the
numbers of a restaurant's orders have no gap; no write took effect twice; no order went to two couriers; four change streams (in four languages) saw the
same events in the same order, and following them gives what is stored; snapshots on any member show books that balance; a session sees its own
writes on any member; members are equal; indexes find what scans find."""
import argparse, collections, glob, os, shutil, signal, subprocess, sys, threading, time
from decimal import Decimal
from pymongo import MongoClient, ReadPreference
from pymongo.errors import PyMongoError
from pymongo.read_concern import ReadConcern
from pymongo.write_concern import WriteConcern

HERE = os.path.dirname(os.path.abspath(__file__))
D = os.environ.get("DATA", "/tmp/food")
os.makedirs(D, exist_ok=True)
p = argparse.ArgumentParser(usage=__doc__)
p.add_argument("db"); p.add_argument("--members", type=int, default=3); p.add_argument("--seconds", type=int, default=40); p.add_argument("--workers", type=int, default=3)
p.add_argument("--faults", default="kill,stepdown,freeze,stop,secondary"); p.add_argument("--langs", default="python,node,go,java,csharp,php,ruby,rust,c"); p.add_argument("--stock", type=int, default=400); p.add_argument("--shards", action="store_true", help="two shards behind two routers, with chunks that move all the time"); p.add_argument("--keep", action="store_true"); p.add_argument("--opts", default="")
o = p.parse_args()
def sh(*a):
    """What servers.sh says. By way of a file, as a server that it starts could keep a pipe open."""
    with open(f"{D}/said", "w+") as f:
        subprocess.run([f"{HERE}/servers.sh", *map(str, a)], check=True, stdout=f, stderr=f, stdin=subprocess.DEVNULL)
        f.seek(0)
        return f.read().strip()


base = (27200 if o.db == "kalki" else 27300) + int(os.environ.get("OFF", 0))
pid = lambda i: int(open(f"{D}/{o.db}{i}.pid").read())
bad = []


def direct(i, **k):
    return MongoClient("127.0.0.1", base + i, directConnection=True, serverSelectionTimeoutMS=2000, socketTimeoutMS=8000, **k)


def primary():
    for _ in range(300):
        for i in range(1, o.members + 1):
            try:
                if direct(i).admin.command("hello")["isWritablePrimary"]:
                    return i
            except PyMongoError:
                pass
        time.sleep(0.1)
    raise SystemExit("no primary")


def pids_of(i):
    r = subprocess.run(["pgrep", "-f", f"port {base + i} "], capture_output=True, text=True).stdout.split()
    return [int(x) for x in r if int(x) != os.getpid()]


def send(i, s):
    for x in pids_of(i):
        os.kill(x, s)


def fault(f):
    a = primary()
    if f == "stepdown":
        try:
            direct(a).admin.command({"replSetStepDown": 10, "secondaryCatchUpPeriodSecs": 5})
        except PyMongoError as e:
            print("  stepdown:", str(e)[:80])
    elif f == "freeze":
        send(a, signal.SIGSTOP); time.sleep(13); send(a, signal.SIGCONT)
    else:
        if f == "secondary":
            a = a % o.members + 1
        send(a, signal.SIGTERM if f == "stop" else signal.SIGKILL)
        while pids_of(a):
            time.sleep(0.05)
        time.sleep(3)
        sh("one", o.db, a)
    t = time.time()
    primary()
    print(f"  {f} of member {a}, primary again after {time.time() - t:.1f} s", flush=True)


def cluster():
    """Two shards, two routers, a config server; the faults are about them."""
    sys.path.insert(0, f"{HERE}/../workflow")
    import servers
    b = os.environ.get("FOOD_BIN", "/tmp/bin")
    return servers.Cluster(o.db, "shards", f"{D}/shards-{o.db}", (28200 if o.db == "kalki" else 28300) + int(os.environ.get("OFF", 0)), {"kalki": os.environ.get("KALKI", f"{HERE}/../../../target/release/kalkidb"), "mongo": f"{b}/mongod", "router": f"{b}/mongos"})


def shard_fault(f):
    s = {"a": sharded.data[0], "b": sharded.data[1], "router": sharded.routers[0], "config": sharded.config}[f]
    s.kill(); time.sleep(1); s.start(); print(f"  {f} killed and started", flush=True)


def move():
    """Moves chunks of every sharded collection between the shards."""
    k, n = MongoClient(uri), 0
    while not over.is_set():
        for ns in ("food.orders", "food.stock", "food.accounts", "food.pings"):
            try:
                u = k.config.collections.find_one({"_id": ns})["uuid"]
                cs = sorted(k.config.chunks.find({"uuid": u}), key=lambda c: str(c["min"]))
                c = cs[n % len(cs)]
                k.admin.command("moveChunk", ns, bounds=[c["min"], c["max"]], to="b" if c["shard"] == "a" else "a")
                audits["move", ns] += 1
            except (PyMongoError, TypeError) as e:
                audits["move", ns, str(getattr(e, "code", None) or type(e).__name__)] += 1
        n += 1
        time.sleep(0.3)


sh("stop", o.db)
for x in glob.glob(f"{D}/{o.db}[0-9]*"):
    shutil.rmtree(x) if os.path.isdir(x) else os.remove(x)
if o.shards:
    sharded = cluster()
    uri = sharded.uri + "?appName=food" + o.opts
    o.faults = o.faults if "," not in o.faults or "a" in o.faults.split(",") else "a,router,b,config,a"
    fault = shard_fault
else:
    print(sh("start", o.db, o.members))
    uri = sh("uri", o.db, o.members) + o.opts
c = MongoClient(uri)
db = c.food
if o.shards:
    c.admin.command("enableSharding", "food", primaryShard="a")
    c.admin.command("balancerStop")
    for n in ("orders", "accounts", "pings"):
        c.admin.command("shardCollection", f"food.{n}", key={"_id": "hashed"})
    c.admin.command("shardCollection", "food.stock", key={"_id": 1})
    for i in (50, 100, 150):
        c.admin.command("split", "food.stock", middle={"_id": i})
db.restaurants.insert_many([{"_id": i, "seq": 0} for i in range(20)])
db.stock.insert_many([{"_id": i, "qty": o.stock} for i in range(200)])
from bson import Decimal128
db.accounts.insert_many([{"_id": f"{k}{i}", "balance": Decimal128("0")} for k, n in (("c", 200), ("r", 20)) for i in range(n)])
db.orders.create_index([("restaurant", 1), ("number", 1)], unique=not o.shards)
db.orders.create_index([("status", 1), ("placedAt", 1)])
db.pings.create_index("of")
logs = f"{D}/logs-{o.db}"
shutil.rmtree(logs, ignore_errors=True); os.makedirs(logs)
langs = o.langs.split(",")
run = lambda l, *a: subprocess.Popen([f"{HERE}/run.sh", l, *map(str, a)], stdout=open(f"{logs}/{l}-{a[0]}.txt", "w"), stderr=subprocess.STDOUT)
watchers = [l for l in ("python", "node", "go", "java")]
ws = {l: run(l, "watch", uri, f"{logs}/watch-{l}") for l in watchers}
while not all(os.path.exists(f"{logs}/watch-{l}") and os.path.getsize(f"{logs}/watch-{l}") for l in watchers):
    time.sleep(0.2)
time.sleep(2)
over = threading.Event()
audits = collections.Counter()


def audit(kind, where):
    """While all this goes on: the books in one snapshot, and a session that must see its own writes on every member."""
    k = MongoClient(uri)
    d, n = k.get_database("food", read_preference=where), 0
    own = d.get_collection("own", write_concern=WriteConcern("majority"))
    while not over.is_set():
        n += 1
        try:
            if kind == "books":
                with k.start_session(snapshot=True) as s:
                    money = next(d.accounts.aggregate([{"$group": {"_id": None, "n": {"$sum": "$balance"}}}], session=s))["n"].to_decimal()
                    made = d.orders.count_documents({}, session=s)
                    seqs = next(d.restaurants.aggregate([{"$group": {"_id": None, "n": {"$sum": "$seq"}}}], session=s))["n"]
                    left = next(d.stock.aggregate([{"$group": {"_id": None, "n": {"$sum": "$qty"}}}], session=s))["n"]
                    sold = next(d.orders.aggregate([{"$unwind": "$lines"}, {"$group": {"_id": None, "n": {"$sum": "$lines.qty"}}}], session=s), {"n": 0})["n"]
                if money != 0 or made != seqs or left + sold != 200 * o.stock:
                    bad.append(f"a snapshot on {where.name} shows money {money}, {made} orders, {seqs} numbers, {left} left, {sold} sold")
            else:
                with k.start_session(causal_consistency=True) as s:
                    i = f"{where.name}-{threading.get_ident()}"
                    own.update_one({"_id": i}, {"$set": {"n": n}}, upsert=True, session=s)
                    got = d.get_collection("own", read_concern=ReadConcern("majority")).find_one({"_id": i}, session=s)
                    got2 = next(d.get_collection("own", read_concern=ReadConcern("majority")).aggregate([{"$match": {"n": n, "_id": i}}], session=s), None)
                if not got or got["n"] != n or not got2:
                    bad.append(f"a session wrote {n} and then read {got} and {got2} from {where.name}")
            audits[kind, where.name] += 1
        except PyMongoError as e:
            audits[kind, where.name, f"{getattr(e, 'code', None) or type(e).__name__}"] += 1
            time.sleep(0.05)


auditors = [threading.Thread(target=audit, args=a) for a in (("books", ReadPreference.PRIMARY_PREFERRED), ("books", ReadPreference.SECONDARY_PREFERRED), ("own", ReadPreference.SECONDARY_PREFERRED), ("own", ReadPreference.NEAREST))]
auditors += [threading.Thread(target=move)] if o.shards else []
[x.start() for x in auditors]
t0 = time.time()
ps = {l: run(l, "storm", uri, o.seconds, o.workers, f"{logs}/{l}") for l in langs}
time.sleep(5)
faults = [f for f in o.faults.split(",") if f]
for f in faults:
    fault(f)
    time.sleep(3)
print(f"faults over after {time.time() - t0:.0f} s", flush=True)
for l, x in ps.items():
    try:
        if x.wait(o.seconds + 90):
            bad.append(f"{l} ended with {x.returncode}: " + open(f"{logs}/{l}-storm.txt").read()[-500:])
    except subprocess.TimeoutExpired:
        bad.append(f"{l} hangs"); x.kill()
over.set()
[x.join() for x in auditors]
db.orders.insert_one({"_id": "stop"})
for l, x in ws.items():
    try:
        if x.wait(60):
            bad.append(f"the stream of {l} ended with {x.returncode}: " + open(f"{logs}/{l}-watch.txt").read()[-700:])
    except subprocess.TimeoutExpired:
        bad.append(f"the stream of {l} hangs"); x.kill()
db.orders.delete_one({"_id": "stop"})

# ---- the rules ----
want = collections.defaultdict(set); dlv = {}; errs = collections.Counter(); per = collections.Counter(); samples = {}
for l in langs:
    for line in open(f"{logs}/{l}") if os.path.exists(f"{logs}/{l}") else []:
        w = line.split()
        if w[0] == "dlv":
            if w[1] in dlv:
                bad.append(f"{w[1]} was given to {dlv[w[1]]} and {w[2]}")
            dlv[w[1]] = w[2]
        else:
            want[w[0]].add(w[1])
            if w[0] == "err":
                errs[(l, w[2])] += 1; samples.setdefault((l, w[2]), line[:220].strip())
            per[l, w[0]] += 1
orders = {d["_id"]: d for d in db.orders.find()}
for k in want["ok"] - orders.keys():
    bad.append(f"confirmed order {k} is lost")
for k in want["sold"] & orders.keys():
    bad.append(f"refused order {k} is there")
for k in orders.keys() - want["ok"] - want["err"]:
    bad.append(f"order {k} is there and nobody knows")
for k, d in orders.items():
    n = len(d["history"])
    if n > 1 or k in want["cook"] and n != 1:
        bad.append(f"{k} has {n} entries in its history")
for k, by in dlv.items():
    if orders.get(k, {}).get("courier") != by:
        bad.append(f"{k} was given to {by}, stored is {orders.get(k, {}).get('courier')}")
pings = collections.Counter(d["of"] for d in db.pings.find())
for k in want["ping"]:
    if pings[k] != 5:
        bad.append(f"{k} has {pings[k]} pings")
total = lambda d: d["total"].to_decimal()
acc = {d["_id"]: d["balance"].to_decimal() for d in db.accounts.find()}
if sum(acc.values()) != 0:
    bad.append(f"the money sums to {sum(acc.values())}")
due, sold, nums = collections.Counter(), collections.Counter(), collections.defaultdict(list)
for d in orders.values():
    due[f"c{d['customer']}"] -= total(d); due[f"r{d['restaurant']}"] += total(d); nums[d["restaurant"]].append(d["number"])
    for x in d["lines"]:
        sold[x["item"]] += x["qty"]
bad += [f"{k} has {v}, not {due[k]}" for k, v in acc.items() if v != due[k]]
bad += [f"stock of {d['_id']} is {d['qty']}, {sold[d['_id']]} sold" for d in db.stock.find() if d["qty"] != o.stock - sold[d["_id"]] or d["qty"] < 0]
seq = {d["_id"]: d["seq"] for d in db.restaurants.find()}
bad += [f"restaurant {r} has numbers with gaps" for r in seq if sorted(nums[r]) != list(range(1, seq[r] + 1))]
seen = {l: open(f"{logs}/watch-{l}").read().split("\n")[1:-1] for l in watchers}
first = seen["python"]
for l, s in seen.items():
    if s != first:
        i = next((i for i, (x, y) in enumerate(zip(s, first)) if x != y), min(len(s), len(first)))
        bad.append(f"the stream of {l} has {len(s)} events, python's {len(first)}; they differ from event {i}: {s[i:i+2]} and {first[i:i+2]}")
state = {}
for e in first:
    op, k, st, co = e.split(" ")
    if op == "insert":
        if k in state:
            bad.append(f"the stream inserts {k} twice")
        state[k] = ["placed", None]
    elif op == "update":
        state[k] = [st if st != "-" else state[k][0], co if co != "-" else state[k][1]]
state.pop("stop", None)
stored = {k: [d["status"], d.get("courier")] for k, d in orders.items()}
if state != stored:
    diff = [k for k in state.keys() | stored.keys() if state.get(k) != stored.get(k)]
    bad.append(f"following the stream gives another result for {len(diff)} orders: " + str([(k, state.get(k), stored.get(k)) for k in diff[:3]]))
for q in ({"status": "delivered"}, {"status": "cooking"}, {"status": "placed"}):
    a, b = (len(list(db.orders.find(q, {"_id": 1}).hint(h))) for h in ([("status", 1), ("placedAt", 1)], [("$natural", 1)]))
    if a != b:
        bad.append(f"{q}: the index finds {a}, a scan {b}")
for _ in range(0 if o.shards else 100):
    hs = []
    for i in range(1, o.members + 1):
        try:
            hs.append(direct(i).food.command("dbHash")["md5"])
        except PyMongoError as e:
            hs.append(str(e)[:60])
    if len(set(hs)) == 1:
        break
    time.sleep(0.3)
else:
    if not o.shards:
        bad.append(f"members differ: {hs}")
for n in db.list_collection_names():
    v = db.command("validate", n)
    if not all(x["valid"] for x in v.get("raw", {"": v}).values()):
        bad.append(f"validate {n}: {str(v)[:300]}")
print(f"{o.db}: {len(orders)} orders, {len(first)} events, {len(dlv)} delivered, faults {faults}")
print("  per language (ok, sold, failed):", {l: (per[l, 'ok'], per[l, 'sold'], per[l, 'err']) for l in langs})
print("  audits:", {" ".join(k): v for k, v in audits.items()})
print("  errors:", dict(sorted(((f"{l} {c}", n) for (l, c), n in errs.items()))))
if os.environ.get("SAMPLES"):
    [print("   ", s) for s in samples.values()]
print("  every rule holds" if not bad else f"  BROKEN ({len(bad)}):\n   " + "\n   ".join(map(str, bad[:12])))
if not o.keep:
    sharded.stop() if o.shards else sh("stop", o.db)
sys.exit(bool(bad))
