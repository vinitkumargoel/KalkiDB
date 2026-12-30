#!/usr/bin/env python3
"""A working day with everybody at once: users post, periods close beside them, reports and checks read snapshots, a change stream feeds a copy,
indexes come and go, and the server may be killed. What must hold is checked all the time and at the end.

    python3 live.py mongodb://127.0.0.1:27102 --seconds 40 --users 8 [--crash "command that kills the server and starts it again"]
"""
import argparse, json, multiprocessing as mp, os, random, subprocess, sys, time, traceback
from collections import Counter
import bson
from pymongo.errors import AutoReconnect, NotPrimaryError
import modules, setup
from base import *
from checks import check
from reports import reports

GONE = (AutoReconnect, NotPrimaryError)          # what a client may see when the server is killed
def ours(x): return isinstance(x, ConnectionFailure) or getattr(x, "code", None) in (239, 246, 11600, 11602, 91, 189, 10107, 13435, 13436) or x.__class__.__name__ in ("ServerSelectionTimeoutError",)

def role(f):
    """A process: goes on until the time is up, collects what went wrong instead of ending."""
    def run(uri, db, seed, stop, q, *a):
        e = Erp(uri, db, seed, who=f"{f.__name__}{seed}"); e.bad, e.lat, e.acked, e.stop = [], {}, [], stop
        try: f(e, *a)
        except Exception as x: e.bad.append(f"{f.__name__} ended: {traceback.format_exc()[-1500:]}")
        q.put((f.__name__, dict(e.stats), e.bad[:20], e.lat, e.acked)); q.close(); q.join_thread()
    run.__name__ = f.__name__; return run

def timed(e, name, g):
    t = time.perf_counter()
    try: r = g()
    except PyMongoError as x:
        if ours(x): e.stats["server gone"] += 1; time.sleep(0.2); return None
        e.bad.append(f"{name}: {type(x).__name__} {getattr(x, 'code', None)} {str(x)[:400]}"); return None
    except AssertionError as x: e.bad.append(f"{name}: {str(x)[:600]}"); return None
    e.lat.setdefault(name, []).append(time.perf_counter() - t); return r

def user(e, day, seconds):
    r = random.Random(e.who); fs, ws = zip(*modules.DAILY)
    while time.time() < e.stop:
        e.today = T0 + dt.timedelta(days=(1 - (e.stop - time.time()) / seconds) * 180); e.lane = r.randrange(LANES); f = r.choices(fs, ws)[0]
        def go():
            no = e.txn(f, e); 
            if isinstance(no, str) and no[:2] in ("PO", "WO", "SO") and no[3:4] == "-": e.acked.append(no)
        timed(e, f.__name__, go)

def closer(e, day, seconds):
    for n in range(5):
        while time.time() < e.stop - seconds * (1 - (n + 1) / 6) + 1: time.sleep(0.05)
        for _ in range(50):
            before = len(e.bad); r = timed(e, "close", lambda: e.txn(modules.close, e, PERIODS[n]))
            if r or len(e.bad) > before: break
            time.sleep(0.2)
        e.acked.append(("closed", PERIODS[n], r))

def auditor(e, *_):
    n = 0
    while time.time() < e.stop:
        n += 1
        for b in timed(e, "check", lambda: e.txn(check, e, {"$natural": 1} if n % 3 == 0 else None)) or []: e.bad.append(f"check {n}: {b}")

def reporter(e, *_):
    """Every report twice in one snapshot, beside writers: the second must say what the first said."""
    while time.time() < e.stop:
        rs = list(reports(T0 + dt.timedelta(days=90))); e.rng.shuffle(rs)
        for name, coll, p, *_ in rs:
            if name.startswith("summary") or time.time() > e.stop: continue
            def go():
                with e.client.start_session(snapshot=True) as s:
                    a, b = ([bson.encode(x) for x in e.db[coll].aggregate(p, session=s)] for _ in range(2)); e.db.items.find_one({}, session=s)
                    from fuzz import near
                    if a != b and not near([bson.decode(x) for x in a], [bson.decode(x) for x in b]): e.bad.append(f"{name}: twice in one snapshot, {len(a)} and {len(b)} rows, first other: {next(((bson.decode(x), bson.decode(y)) for x, y in zip(a, b) if x != y), None)}"[:900])
            timed(e, f"report {name}", go)

def follower(e, colls, q2=None):
    """A copy of collections kept by a change stream from the changes alone, as a warehouse of data would. It goes on by its token when the server was gone."""
    copy = {c: {} for c in colls}; token = None; done = False
    def path(d, k, v=None, drop=False):
        ks = k.split(".")
        for x in ks[:-1]: d = d[int(x)] if isinstance(d, list) else d.setdefault(x, {})
        x = ks[-1]
        if isinstance(d, list):
            i = int(x)
            if drop: d[i] = None
            elif i < len(d): d[i] = v
            else: d.extend([None] * (i - len(d)) + [v])
        elif drop: d.pop(x, None)
        else: d[x] = v
    last = None
    while not done:
        try:
            with e.db.watch([{"$match": {"ns.coll": {"$in": colls + ["marker"]}}}], **({"resume_after": token} if token else {"start_at_operation_time": e.start}), max_await_time_ms=300) as s:
                while not done:
                    c = s.try_next(); token = s.resume_token
                    if c is None:
                        if time.time() > e.stop + 60: e.bad.append("the marker never came"); done = True
                        continue
                    if last and c["clusterTime"] < last: e.bad.append("the stream went back in time")
                    last = c["clusterTime"]; o, n = c["operationType"], c["ns"]["coll"]; e.stats[o] += 1
                    if n == "marker": done = True; break
                    k = c["documentKey"]["_id"]; k = k if isinstance(k, str) else str(k)
                    if o == "insert":
                        if k in copy[n]: e.bad.append(f"{n} {k} was inserted twice")
                        copy[n][k] = c["fullDocument"]
                    elif o == "delete": copy[n].pop(k)
                    elif o == "replace": copy[n][k] = c["fullDocument"]
                    elif o == "update":
                        u = c["updateDescription"]; d = copy[n][k]
                        for t in u.get("truncatedArrays", []):
                            x = d
                            for y in t["field"].split("."): x = x[int(y)] if isinstance(x, list) else x[y]
                            del x[t["newSize"]:]
                        for y, v in u["updatedFields"].items(): path(d, y, v)
                        for y in u["removedFields"]: path(d, y, drop=True)
        except PyMongoError as x:
            if not ours(x): e.bad.append(f"stream: {getattr(x, 'code', None)} {str(x)[:300]}"); return
            e.stats["server gone"] += 1; time.sleep(0.3)
    for n in colls:
        real = {str(d["_id"]): d for d in e.db[n].find()}; off = [k for k in real.keys() | copy[n].keys() if real.get(k) != copy[n].get(k)]
        if off: e.bad.append(f"{len(off)} of {len(real)} {n} differ from the stream's copy: {off[:3]} {real.get(off[0])} {copy[n].get(off[0])}"[:1500])
        e.stats[f"{n} same"] = len(real) - len(off)

def dba(e, *_):
    """Indexes are built and dropped, rules changed and summary tables swapped while all work."""
    ix = [("moves", [("wh", 1), ("at", -1)]), ("lots", [("value", 1)]), ("journal", [("lines.acct", 1), ("date", 1)]), ("workOrders", [("ops.wc", 1), ("status", 1)]), ("lots", [("at", 1), ("kind", 1)])]
    while time.time() < e.stop:
        c, k = e.rng.choice(ix); timed(e, "createIndex", lambda: e.db[c].create_index(k)); time.sleep(0.3)
        timed(e, "$out", lambda: list(e.db.moves.aggregate([{"$group": {"_id": "$item", "q": {"$sum": "$qty"}}}, {"$out": "stockNow"}])))
        def swap():
            if "stockNow" in e.db.list_collection_names(): e.db.stockNow.rename("stockShown", dropTarget=True)
        timed(e, "rename", swap)
        timed(e, "collMod", lambda: e.db.command("collMod", "lots", validationLevel=e.rng.choice(["strict", "moderate"])))
        name = "_".join(f"{a}_{b}" for a, b in k)
        try: timed(e, "dropIndex", lambda: e.db[c].drop_index(name))
        except Exception: pass

def crasher(e, cmd, seconds):
    while time.time() < e.stop - 6:
        time.sleep(e.rng.uniform(3, 7)); e.stats["crashes"] += 1; subprocess.run(cmd, shell=True, check=True)

def main():
    a = argparse.ArgumentParser(); a.add_argument("uri"); a.add_argument("--seconds", type=float, default=40); a.add_argument("--users", type=int, default=8); a.add_argument("--crash"); a.add_argument("--seed", type=int, default=1); a.add_argument("--db", default="live"); a.add_argument("--without", default=""); a = a.parse_args()
    e = Erp(a.uri, a.db, a.seed); e.client.drop_database(a.db); setup.schema(e.db); setup.master(e); start = e.client.admin.command("hello")["operationTime"] if False else e.client.admin.command("ping").get("operationTime")
    q, stop = mp.Queue(), time.time() + a.seconds; ps = []
    Erp.start = start
    def go(f, seed, *args):
        if f.__name__ in a.without.split(","): return
        p = mp.Process(target=role(f), args=(a.uri, a.db, seed, stop, q, *args), daemon=True); p.start(); ps.append(p)
    FOLLOW = ["lots", "workOrders", "journal", "purchaseOrders", "invoices", "balances"]
    go(follower, 1, [c for c in FOLLOW if c != "balances"]); time.sleep(0.2); modules.open_books(e)
    for n in range(a.users): go(user, 100 * a.seed + n, 0, a.seconds)
    go(closer, 2, 0, a.seconds); go(auditor, 3); go(reporter, 4); go(dba, 5)
    if a.crash: go(crasher, 6 + a.seed, a.crash, a.seconds)
    while time.time() < stop + 2: time.sleep(0.2)
    for _ in range(60):
        try: 
            alive = sum(p.is_alive() for p in ps)
            if alive <= 1 or time.time() > stop + 45: break
        finally: time.sleep(0.5) if alive > 1 and q.empty() else None
        if not q.empty(): break
    out = []
    want = len(ps) - (not "follower" in a.without)
    while len(out) < want and time.time() < stop + 60:
        try: out.append(q.get(timeout=5))
        except Exception: pass
    for _ in range(30):
        try: e.db.marker.insert_one({"end": 1}); break
        except PyMongoError: time.sleep(0.5)
    while len(out) < len(ps) and time.time() < stop + 90:
        try: out.append(q.get(timeout=5))
        except Exception: pass
    if len(out) < len(ps): print(f"{len(ps) - len(out)} processes never ended")
    st, lat, bad, acked, closed = Counter(), {}, Counter(), [], []
    for n, s, b, l, k in out:
        for x, v in s.items(): st[f"{n}: {x}"] += v
        for x in b: bad[x[:1100]] += 1
        for x, v in l.items(): lat.setdefault(x, []).extend(v)
        acked += [x for x in k if isinstance(x, str)]; closed += [x for x in k if not isinstance(x, str)]
    for b in e.txn(check, e) or []: bad[f"at the end: {b}"] += 1
    for c, k in (("purchaseOrders", "PO"), ("workOrders", "WO"), ("salesOrders", "SO")):
        have = {d["_id"] for d in e.db[c].find({}, {"_id": 1})}; gone = [x for x in acked if x.startswith(k) and x not in have]
        if gone: bad[f"{len(gone)} confirmed {c} are gone: {gone[:3]}"] += 1
    for c in e.db.list_collection_names():
        if not c.startswith("system.") and c != "stockByItem":
            v = e.db.command("validate", c, full=True)
            if not v["valid"]: bad[f"validate {c}: {v.get('errors')}"] += 1
    print(f"committed: {st['user: committed'] / a.seconds:.0f} a second; tried again: {sum(v for k, v in st.items() if k.startswith('user: retry'))}; documents:", {c: e.db[c].estimated_document_count() for c in ("journal", "moves", "lots")})
    print("closed:", closed); print({k: v for k, v in sorted(st.items()) if "refused" not in k})
    def pct(v, p): v = sorted(v); return v[min(len(v) - 1, int(len(v) * p))] * 1000
    print("ms, middle and 99 of 100:", {k: f"{pct(v, .5):.1f} {pct(v, .99):.0f} ({len(v)})" for k, v in sorted(lat.items())})
    print("WRONG:" if bad else "nothing wrong")
    for x, n in bad.most_common(25): print(f"  {n} x {x}")
    sys.exit(bool(bad))
if __name__ == "__main__": main()
