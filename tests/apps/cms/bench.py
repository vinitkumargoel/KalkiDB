#!/usr/bin/env python3
"""How fast the content management system runs on each server. One server at a time, on the same two cores and with the same memory (control groups, needs root),
the same content, indexes and rules, every write confirmed when it is on the disk. The clients have the other cores.

    python3 bench.py mongodb out.jsonl [entries] [runs]        python3 bench.py kalkidb out.jsonl        python3 bench.py table out.jsonl"""
import json, multiprocessing as mp, os, random, statistics as st, subprocess, sys, time
import servers
from cms import *
from lib import *
CORES, MEMORY = "0-1", 4 << 30         # MongoDB gets a cache of 1.5 GB, what it takes by itself on a machine with 4 GB
CLIENTS, SECONDS = 8, float(os.environ.get("SECONDS", 2))
W = "river stone market coffee house garden winter summer music travel science politics sport health weather region people report story guide".split()
LOC = {"en": None, "de": "en", "de-AT": "de", "es": "en", "pt": "es", "pt-BR": "pt"}
TYPES = ["news", "page", "product", "event", "author"]
BRANDS = [f"brand{i}" for i in range(200)]
oid = lambda n: ObjectId(f"{n + 1:024x}")
text = lambda r, n: " ".join(r.choices(W, k=n))

def entry(r, i, n):
    t = TYPES[i % 5]; f = {"title": f"{text(r, 4)} {i}", "body": {"blocks": [{"kind": r.choice(["p", "img", "quote"]), "n": k, "text": text(r, 25)} for k in range(r.randint(2, 6))]}, "price.eur": round(r.random() * 500, 2), "rating": r.randint(1, 5), "brand": r.choice(BRANDS), "größe": r.choice(["S", "M", "L", 38, 40.5, None]), "stock": r.choice([r.randint(0, 900), None, "on order"])}
    if i % 50 == 0: f["$ref"] = f"ext{i}"
    d = {"_id": oid(i), "type": t, "status": r.choices(["draft", "published", "archived"], [3, 6, 1])[0], "v": 1, "site": i % 20, "author": f"u{r.randint(1, 300)}", "tags": r.sample(W, 3), "slug": f"s{i}", "f": f, "refs": [{"field": "brand", "to": oid(r.randrange(n))} for _ in range(r.randint(0, 3))], "updated": T0 - dt.timedelta(minutes=r.randint(0, 500000)), "path": [], "pos": i, "deleted": None}
    if r.random() < .6: d["i18n"] = {l: {"title": f"{l} {text(r, 4)}", "seo.text": text(r, 8)} for l in r.sample(["de", "es", "pt", "de-AT"], r.randint(1, 3))}
    return d

def load(db, n):
    s = Site(One(db), random.Random(1)); s.install(LOC)
    for t in TYPES: s.types[t] = {"_id": t, "fields": [{"key": "title", "kind": "text", "need": True, "rule": {"maxLength": 200}}, {"key": "body", "kind": "rich"}, {"key": "price.eur", "kind": "number", "rule": {"minimum": 0}}, {"key": "rating", "kind": "number"}, {"key": "brand", "kind": "text"}]}
    print(s.validators()); r = random.Random(7); t0 = time.time()
    for a in range(0, n, 1000):
        ds = [entry(r, i, n) for i in range(a, min(n, a + 1000))]
        x = run(db, {"insert": "entries", "documents": ds, "ordered": False, "writeConcern": {"w": "majority", "j": True}}); assert x.get("n") == len(ds), show(x)
        p = [{"_id": d["_id"], "type": d["type"], "title": d["f"]["title"], "url": f"/{d['type']}/{d['slug']}", "at": d["updated"], "tags": d["tags"], "f": d["f"], "refs": d["refs"], "v": 1} for d in ds if d["status"] == "published"]
        run(db, {"insert": "published", "documents": p, "ordered": False}); run(db, {"insert": "revisions", "documents": [{"_id": f"{d['_id']}/1", "entry": d["_id"], "v": 1, "f": d["f"]} for d in ds]})
        run(db, {"insert": "jobs", "documents": [{"_id": f"{d['_id']}/x", "entry": d["_id"], "do": "x", "at": T0 + dt.timedelta(seconds=i), "state": "done" if i % 5 else "wait"} for i, d in enumerate(ds)]})
    return time.time() - t0

class Quiet(One):
    """Counts errors instead of comparing answers."""
    bad = 0
    def both(self, cmd, what="", **k):
        a = super().both({**cmd, **({"writeConcern": {"w": "majority", "j": True}} if next(iter(cmd)) in ("insert", "update", "delete", "findAndModify") and not self.s else {})}, what, **k)
        if "error" in a or "writeErrors" in a: self.bad += 1; self.last = a
        return a
def acts(s, r, n):
    one = lambda: oid(r.randrange(n)); row = lambda k, op, v, to=None: {"key": k, "op": op, "value": v, "to": to}; ty = lambda: r.choice(TYPES)
    def job(sort):       # it repeats, so it is put back for a later time and there are always 10,000 that wait
        x = s.ask({"findAndModify": "jobs", "query": {"state": "wait", "at": {"$lte": T0 + dt.timedelta(days=900)}}, "sort": sort, "update": {"$set": {"at": T0 + dt.timedelta(seconds=r.randint(9000, 9000000))}}, "new": True}, "job"); assert x["value"], x
    def address(): i = r.randrange(n); s.page_by_url(TYPES[i % 5], f"/{TYPES[i % 5]}/S{i}")
    def create():
        s.ids += 1; d = entry(r, r.randrange(5), n); d["_id"] = ObjectId(); d["slug"] = str(d["_id"]); s.ask({"insert": "entries", "documents": [d]}, "create"); s.save_revision(d["_id"])
    return {
        "page with references, 3 levels": lambda: s.page(one(), "de-AT"),
        "page by its address": address,
        "filter: brand and rating": lambda: s.listing(ty(), {"join": "all", "rows": [row("brand", "is", r.choice(BRANDS)), row("rating", "over", 2)]}, "updated"),
        "filter: one of several fields": lambda: s.listing(ty(), {"join": "any", "rows": [row("brand", "is", r.choice(BRANDS)), row("title", "is", "none"), row("stock", "is", r.randint(0, 900))]}, "updated"),
        "filter: mixed values of a size": lambda: s.listing(ty(), {"join": "all", "rows": [row("größe", "in", [38, "M"]), row("rating", "is", 5)]}, "updated", r.randrange(5)),
        "filter: field with a dot in its name": lambda: s.listing(ty(), {"join": "all", "rows": [row("price.eur", "between", (a := r.random() * 400), a + 20)]}, "updated"),
        "facets of a type": lambda: s.facets(ty(), "brand", {"join": "all", "rows": [row("rating", "is", r.randint(1, 5))]}),
        "full text search": lambda: s.ask({"find": "published", "filter": {"$text": {"$search": f'"{r.choice(W)} {r.choice(W)}"'}}, "projection": {"title": 1, "s": {"$meta": "textScore"}}, "sort": {"s": {"$meta": "textScore"}}, "limit": 10}, "search"),
        "newest entries through a view": lambda: s.feed(ty(), "de"),
        "who refers to an entry": lambda: s.find("entries", {"refs.to": one(), "deleted": None}, "who", projection={"_id": 1}),
        "edit a field, keep the version": lambda: s.edit(one(), "rating", r.randint(1, 5)),
        "edit a field with a dot in its name": lambda: s.edit(one(), "price.eur", r.random()),
        "edit blocks in a list": lambda: s.blocks(one(), "mark", value=r.random()),
        "translate a field": lambda: s.translate(one(), "de", "title", text(r, 4)),
        "create an entry": create,
        "publish in a transaction": lambda: s.publish(one(), "de"),
        "take a scheduled job, by time": lambda: job({"at": 1}),
        "take a scheduled job, by time and _id": lambda: job({"at": 1, "_id": 1}),
        "report: what is not translated": lambda: s.missing("de"),
        "dashboard of all entries": s.dashboard}
SLOW = {"page with references, 3 levels", "filter: mixed values of a size", "newest entries through a view", "report: what is not translated", "dashboard of all entries", "facets of a type", "filter: field with a dot in its name", "full text search"}

def client(uri, what, seed, n, until, q):
    r = random.Random(seed); srv = Quiet(connect(uri).bench); s = Site(srv, r); s.locales = list(LOC); f = acts(s, r, n)[what]; run(srv.db, {"ping": 1}); srv.bad = 0; again = 0
    while time.time() < until[0]: time.sleep(.001)
    out = []
    while time.time() < until[1]:
        b, t = srv.bad, time.perf_counter()
        try: f()
        except PyMongoError: again += 1; srv.s = None; continue
        if srv.bad == b: out.append(time.perf_counter() - t)
        else: again += 1; srv.s = None
    q.put((out, len(out) / (time.time() - until[0]), again, show(getattr(srv, "last", ""), 300)))
def measure(uri, what, clients, n, seconds, seed):
    q = mp.Queue(); t = time.time() + .5; ps = [mp.Process(target=client, args=(uri, what, seed * 100 + i, n, (t, t + seconds), q)) for i in range(clients)]
    [p.start() for p in ps]; rs = [q.get() for _ in ps]; [p.join() for p in ps]; ts = sorted(x for r in rs for x in r[0]); again = sum(r[2] for r in rs)
    if not ts: return {"ops": 0, "p50": 0, "p99": 0, "again": again, "why": rs[0][3]}
    return {"ops": sum(r[1] for r in rs), "calls": len(ts), "p50": ts[len(ts) // 2] * 1e3, "p99": ts[min(len(ts) - 1, int(len(ts) * .99))] * 1e3, "again": again, **({"why": rs[0][3]} if again else {})}

def main(name, out, n, runs):
    os.sched_setaffinity(0, range(2, os.cpu_count())); other = [k for k in servers.PORTS if k != name]; [servers.stop(o) for o in other]; os.makedirs(servers.DATA, exist_ok=True)
    for c in ("memory", "cpuset"): os.makedirs(f"/sys/fs/cgroup/{c}/cms", exist_ok=True)
    w = lambda p, v: open(f"/sys/fs/cgroup/{p}", "w").write(str(v))
    w("cpuset/cms/cpuset.cpus", CORES); w("cpuset/cms/cpuset.mems", "0"); w("memory/cms/memory.limit_in_bytes", MEMORY)
    mk = lambda: subprocess.run([sys.executable, "-c", f"""
import os,sys; sys.path.insert(0,{os.path.dirname(os.path.abspath(__file__))!r}); os.sched_setaffinity(0,{{0,1}})
for c in ('memory','cpuset'): open(f'/sys/fs/cgroup/{{c}}/cms/cgroup.procs','w').write(str(os.getpid()))
import servers; servers.CACHE='1.5'; servers.start({name!r},{os.environ.get('KALKI')!r})"""], check=True)
    mk(); uri = f"mongodb://127.0.0.1:{servers.PORTS[name]}"; db = connect(uri).bench; f = open(out, "a"); pid = int(open(f"{servers.DATA}/{name}.pid").read())
    tell = lambda **k: (f.write(json.dumps({"db": name, **k}) + "\n"), f.flush(), print(name, k, flush=True))
    rss = lambda: next(int(l.split()[1]) / 1024 for l in open(f"/proc/{pid}/status") if l.startswith("VmRSS")); size = lambda: int(subprocess.run(["du", "-sm", f"{servers.DATA}/{name}"], capture_output=True, text=True).stdout.split()[0])
    t = load(db, n); tell(what="load", entries=n, seconds=t); time.sleep(5); db.client.admin.command("fsync"); st0 = db.command("dbStats"); tell(what="after load", rss=rss(), disk=size(), data=st0["dataSize"] / 2**20, storage=st0["storageSize"] / 2**20, index=st0["indexSize"] / 2**20)
    names = list(acts(Site(One(db), random.Random(0)), random.Random(0), 1)); names = [x for x in names if os.environ.get("ONLY", "") in x]
    for rep in range(runs):
        for x in names:
            for c in (1, CLIENTS):
                tell(what=x, clients=c, run=rep, **measure(uri, x, c, n, SECONDS * (2 if x in SLOW else 1), rep * 7 + c))
                # the faster server has made more of them, and would have more to read from now on
                if x.startswith("create"): run(db, {"delete": "entries", "deletes": [{"q": {"_id": {"$gt": oid(n)}}, "limit": 0}]}); time.sleep(2)
    tell(what="after the work", rss=rss(), disk=size())
    for rep in range(runs):
        for what, cmd in {"build a wildcard index": {"createIndexes": "entries", "indexes": [{"key": {"$**": 1}, "name": "all"}]}, "add a field to a fifth of all entries": {"update": "entries", "updates": [{"q": {"type": "page"}, "u": {"$set": {f"f.new{rep}": rep}}, "multi": True}], "writeConcern": {"w": "majority", "j": True}}, "new rule and look for what breaks it": {"find": "entries", "filter": {"$nor": [{"$jsonSchema": {"properties": {"f": {"properties": {"rating": {"maximum": 4}, "stock": {"bsonType": ["int", "null"]}}}}}}]}, "projection": {"_id": 1}}}.items():
            t = time.perf_counter(); a = run(db, cmd); tell(what=what, single=True, run=rep, ms=(time.perf_counter() - t) * 1e3, **({"error": show(a, 200)} if "error" in a or "writeErrors" in a else {}))
        run(db, {"dropIndexes": "entries", "index": "all"})
    servers.stop(name)

def table(path):
    rows = [json.loads(l) for l in open(path)]; med = st.median; g = {}
    for r in rows:
        if "clients" in r: g.setdefault((r["what"], r["clients"]), {}).setdefault(r["db"], []).append(r)
        elif r.get("single"): g.setdefault((r["what"], 0), {}).setdefault(r["db"], []).append(r)
    f = lambda x: f"{x:,.0f}" if x >= 100 else f"{x:.1f}" if x >= 10 else f"{x:.2f}"
    for c in (CLIENTS, 1):
        print(f"\n{c} client{'s' * (c > 1)}\n\n| Operation | MongoDB ops/s | KalkiDB ops/s | KalkiDB is | MongoDB median / p99 ms | KalkiDB median / p99 ms | ops/s in each run, MongoDB; KalkiDB |\n| --- | ---: | ---: | --- | ---: | ---: | --- |")
        for (w, k), v in g.items():
            if k != c or len(v) < 2: continue
            m, q = ({x: med(r[x] for r in v[d]) for x in ("ops", "p50", "p99")} for d in ("mongodb", "kalkidb")); x = q["ops"] / m["ops"]
            print(f"| {w} | {f(m['ops'])} | {f(q['ops'])} | {x:.1f}x faster |" if x >= 1.05 else f"| {w} | {f(m['ops'])} | {f(q['ops'])} | {1/x:.1f}x slower |" if x < .95 else f"| {w} | {f(m['ops'])} | {f(q['ops'])} | the same |", f"{f(m['p50'])} / {f(m['p99'])} | {f(q['p50'])} / {f(q['p99'])} |", "; ".join(", ".join(f(r["ops"]) for r in v[d]) for d in ("mongodb", "kalkidb")), "|")
    print("\n| Once | MongoDB ms | KalkiDB ms | KalkiDB is |\n| --- | ---: | ---: | --- |")
    for (w, k), v in g.items():
        if k == 0: m, q = (med(r["ms"] for r in v[d]) for d in ("mongodb", "kalkidb")); print(f"| {w} | {f(m)} | {f(q)} | {m/q:.1f}x faster |" if m > q else f"| {w} | {f(m)} | {f(q)} | {q/m:.1f}x slower |")
    for r in rows:
        if r["what"] in ("load", "after load", "after the work"): print({k: round(v) if isinstance(v, float) else v for k, v in r.items()})
    print("tried again:", {(r["db"], r["what"], r["clients"]): r["again"] for r in rows if r.get("again")})
if __name__ == "__main__":
    a = sys.argv
    if a[1] == "table": table(a[2])
    else: main(a[1], a[2], int(a[3]) if len(a) > 3 else 50000, int(a[4]) if len(a) > 4 else 3)
