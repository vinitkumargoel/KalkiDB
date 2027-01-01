#!/usr/bin/env python3
"""Vector search in many situations, for a server with createSearchIndexes and $vectorSearch: KalkiDB, or MongoDB with mongot.
Every answer is compared with the true nearest documents, as a fast wrong answer is worth nothing. A server that lets numCandidates
decide how well it searches gets the smallest number with which it finds what --recall asks for, in each situation anew.

usage: vectors.py <url> <vectors.f32> <queries.f32> --dims 768 [--rows N] [--similarity cosine] [--quantization none|scalar|binary]
                  [--only load,latency,...] [--recall 0.99] [--seconds 4] [--pids 1,2] [--out results.json]
The files hold float32 numbers and nothing else. Keep server and clients on cores of their own: taskset -c 2,3 vectors.py ...
Needs numpy and pymongo."""
import argparse, json, multiprocessing as mp, os, time
os.environ.setdefault("OPENBLAS_NUM_THREADS", "2")
import numpy as np, pymongo
from bson.binary import Binary
from pymongo.operations import SearchIndexModel

p = argparse.ArgumentParser(description=__doc__.splitlines()[0])
p.add_argument("url"); p.add_argument("vectors"); p.add_argument("queries")
p.add_argument("--dims", type=int, default=768); p.add_argument("--rows", type=int, default=100000)
p.add_argument("--similarity", default="cosine", choices=["cosine", "euclidean", "dotProduct"])
p.add_argument("--quantization"); p.add_argument("--only", default="load,latency,clients,writes,fresh,churn,memory")
p.add_argument("--recall", type=float, default=.99); p.add_argument("--seconds", type=float, default=4); p.add_argument("--asked", type=int, default=100)
p.add_argument("--pids", default=""); p.add_argument("--out"); p.add_argument("--clients", default="1,8,32"); p.add_argument("--situations", default="")
a = p.parse_args()
D, N = a.dims, a.rows
X = np.fromfile(a.vectors, np.float32, N * D).reshape(-1, D)
N = len(X)
Q = np.fromfile(a.queries, np.float32).reshape(-1, D)[:a.asked]
R = np.random.default_rng(1)
rank = R.integers(0, 1000, N)
# a field that goes with the meaning, as categories do: the nearest of 40 documents
centers = X[R.choice(N, 40, replace=False)]
unit = lambda m: m / np.maximum(np.linalg.norm(m, axis=-1, keepdims=True), 1e-30)
kind = np.concatenate([np.argmax(unit(X[i:i + 50000]) @ unit(centers).T, 1) for i in range(0, N, 50000)])
near = np.argsort(-(unit(Q) @ unit(centers).T), 1)
binary = lambda v: Binary(b"\x27\x00" + np.asarray(v, np.float32).tobytes(), 9)
NAME = "v"
# name: how many results, the filter for query i, and which rows pass it
SITUATIONS = {
    "top 10": (10, None, None),
    "top 100": (100, None, None),
    "top 10, whole documents": (10, None, None),
    "filter keeps 50%": (10, lambda i: {"rank": {"$lt": 500}}, lambda i: rank < 500),
    "filter keeps 10%": (10, lambda i: {"rank": {"$lt": 100}}, lambda i: rank < 100),
    "filter keeps 1%": (10, lambda i: {"rank": {"$lt": 10}}, lambda i: rank < 10),
    "filter keeps 0.1%": (10, lambda i: {"rank": 7}, lambda i: rank == 7),
    "own category": (10, lambda i: {"kind": int(near[i][0])}, lambda i: kind == near[i][0]),
    "far category": (10, lambda i: {"kind": int(near[i][30])}, lambda i: kind == near[i][30]),
    "two fields": (10, lambda i: {"$and": [{"kind": {"$in": [int(k) for k in near[i][:5]]}}, {"rank": {"$gte": 200, "$lt": 600}}]}, lambda i: np.isin(kind, near[i][:5]) & (rank >= 200) & (rank < 600)),
}
if a.situations: SITUATIONS = {k: v for k, v in SITUATIONS.items() if k in a.situations.split(",")}
CANDIDATES = [20, 50, 100, 200, 400, 800, 1600, 3200, 6400, 10000]


def connect():
    return pymongo.MongoClient(a.url, serverSelectionTimeoutMS=60000, directConnection=True).bench


def score(m):
    """How near these are to each query: higher is nearer."""
    if a.similarity == "cosine": return unit(m) @ unit(Q).T
    return m @ Q.T if a.similarity == "dotProduct" else 2 * m @ Q.T - (m ** 2).sum(1)[:, None]


def truth(name):
    """The true nearest documents of each query."""
    k, _, rows = SITUATIONS[name]
    all = np.concatenate([score(X[i:i + 100000]) for i in range(0, N, 100000)])
    out = []
    for i in range(len(Q)):
        s = all[:, i] if rows is None else np.where(rows(i), all[:, i], -np.inf)
        best = np.argpartition(-s, min(k, N - 1))[:k]
        best = best[np.isfinite(s[best])]
        out.append(set(best.tolist()))
    return out


def pipe(name, i, n, exact=False):
    k, f, _ = SITUATIONS[name]
    s = {"index": NAME, "path": "e", "queryVector": binary(Q[i]), "limit": k}
    s.update({"exact": True} if exact else {"numCandidates": max(n, k)})
    if f: s["filter"] = f(i)
    return [{"$vectorSearch": s}] + ([] if "whole" in name else [{"$project": {"_id": 1}}])


def ask(db, name, i, n, exact=False):
    return [d["_id"] for d in db.c.aggregate(pipe(name, i, n, exact))]


def rounds(db, name, n, want, exact=False, count=None):
    for i in range(3): ask(db, name, i, n, exact)
    ms, hit, of = [], 0, 0
    for i in range(count or len(Q)):
        t = time.perf_counter(); r = ask(db, name, i, n, exact); ms.append((time.perf_counter() - t) * 1e3)
        if want: hit += len(set(r) & want[i]); of += len(want[i])
    return {"ms": round(float(np.median(ms)), 2), "p95": round(float(np.percentile(ms, 95)), 2), "p99": round(float(np.percentile(ms, 99)), 2), "recall": round(hit / of, 4) if of else None, "candidates": n}


def tuned(db, name, want):
    """The smallest numCandidates that find enough, or the first that find about as much as any. All that was tried is noted."""
    tried = []
    for n in [n for n in CANDIDATES if n >= SITUATIONS[name][0]]:
        tried.append(rounds(db, name, n, want))
        if tried[-1]["recall"] >= a.recall or len(tried) > 2 and tried[-1]["recall"] < tried[-3]["recall"] + .002: break
    most = max(x["recall"] for x in tried)
    best = next(x for x in tried if x["recall"] >= min(a.recall, most - .002))
    return {**best, "tried": [[x["candidates"], x["ms"], x["recall"]] for x in tried]}


def client(url, name, n, seconds, go, out):
    db = connect(); i = os.getpid(); ask(db, name, i % len(Q), n); go.wait(); end, ms = time.time() + seconds, []
    while time.time() < end:
        i += 1; t = time.perf_counter(); ask(db, name, i % len(Q), n); ms.append((time.perf_counter() - t) * 1e3)
    out.put(ms)


def many(clients, name, n):
    go, out = mp.Event(), mp.Queue()
    ps = [mp.Process(target=client, args=(a.url, name, n, a.seconds, go, out)) for _ in range(clients)]
    [x.start() for x in ps]; time.sleep(1 + clients / 20); go.set()
    ms = np.concatenate([out.get() for _ in ps]); [x.join() for x in ps]
    return {"per second": round(len(ms) / a.seconds, 1), "ms": round(float(np.median(ms)), 2), "p99": round(float(np.percentile(ms, 99)), 2)}


def writer(rate, stop, done):
    """Writes vectors again that are there already, so that the truth stays."""
    db, r, n, start = connect(), np.random.default_rng(5), 0, time.time()
    while not stop.is_set():
        i = int(r.integers(N)); db.c.update_one({"_id": i}, {"$set": {"e": binary(X[i]), "n": n}}); n += 1
        wait = start + n / rate - time.time()
        if wait > 0: time.sleep(wait)
    done.value = n / (time.time() - start)


def doc(i, v): return {"_id": i, "e": binary(v), "rank": int(rank[i % N]), "kind": int(kind[i % N]), "title": f"Document {i} " + "about things " * 6}


def ready(db, secs=7200):
    """Until the index finds what it should. That it says READY is not enough."""
    want = truth_of["top 10"]; end = time.time() + secs
    while time.time() < end:
        try:
            l = list(db.c.list_search_indexes())
            if l and l[0]["status"] == "READY" and np.mean([len(set(ask(db, "top 10", i, 800)) & want[i]) for i in range(20)]) >= 9.0: return
        except pymongo.errors.OperationFailure: pass
        time.sleep(.1)
    raise SystemExit("the index does not get ready")


truth_of = {"top 10": truth("top 10")} if "top 10" in SITUATIONS else {}
out = {"rows": N, "dims": D, "similarity": a.similarity, "quantization": a.quantization}


def note(name, r):
    out[name] = r; print(f"{name:34}", json.dumps(r), flush=True)
    if a.out: json.dump(out, open(a.out, "w"), indent=1)


if __name__ == "__main__":
    db, only = connect(), a.only.split(",")
    if "load" in only:
        db.c.drop(); t = time.time()
        for i in range(0, N, 1000): db.c.insert_many([doc(j, X[j]) for j in range(i, min(N, i + 1000))], ordered=False)
        loaded = time.time() - t
        field = {"type": "vector", "path": "e", "numDimensions": D, "similarity": a.similarity}
        if a.quantization: field["quantization"] = a.quantization
        t = time.time(); db.c.create_search_index(SearchIndexModel(name=NAME, type="vectorSearch", definition={"fields": [field, {"type": "filter", "path": "rank"}, {"type": "filter", "path": "kind"}]}))
        ready(db); note("load", {"documents s": round(loaded, 1), "index ready s": round(time.time() - t, 2)})
    if "ready" in only: t = time.time(); ready(db); note("ready after a start", {"s": round(time.time() - t, 2)})
    n = 100
    if "latency" in only:
        for name in SITUATIONS:
            want = truth_of.setdefault(name, truth(name)); r = tuned(db, name, want); note(name, r)
            if name == "top 10": n = r["candidates"]
        note("exact", rounds(db, "top 10", 0, truth_of["top 10"], True, 20))
    elif out.get("top 10") is None and {"clients", "writes", "churn"} & set(only): n = tuned(db, "top 10", truth_of["top 10"])["candidates"]
    if "clients" in only:
        for name in [x for x in ("top 10", "filter keeps 10%") if x in SITUATIONS]:
            m = n if name == "top 10" else out.get(name, {}).get("candidates", n)
            for c in map(int, a.clients.split(",")): note(f"{c} clients, {name}", many(c, name, m))
    if "writes" in only:
        for rate in (200, 2000):
            stop, done = mp.Event(), mp.Value("d"); w = mp.Process(target=writer, args=(rate, stop, done)); w.start(); time.sleep(2)
            r = [rounds(db, "top 10", n, truth_of["top 10"]) for _ in range(3)]; stop.set(); w.join()
            note(f"beside {rate} writes/s", {**sorted(r, key=lambda x: x["ms"])[1], "p99": max(x["p99"] for x in r), "recall": min(x["recall"] for x in r), "writes/s": round(done.value)})
    if "fresh" in only:
        seen = []
        for i in range(12):
            v = R.normal(size=D).astype(np.float32); db.c.insert_one({"_id": N + i, "e": binary(v), "rank": 2000, "kind": -1}); t = time.perf_counter()
            while [d["_id"] for d in db.c.aggregate([{"$vectorSearch": {"index": NAME, "path": "e", "queryVector": binary(v), "numCandidates": 100, "limit": 1}}, {"$project": {"_id": 1}}])] != [N + i] and time.perf_counter() - t < 60: time.sleep(.002)
            seen.append((time.perf_counter() - t) * 1e3)
        db.c.delete_many({"_id": {"$gte": N}}); note("insert until found", {"ms": round(float(np.median(seen)), 1), "most": round(max(seen), 1)})
    if "churn" in only:
        # a third of the documents swap their vectors, then the same is asked
        some = R.permutation(N)[:N // 3]; other = np.roll(some, 1); t = time.time()
        for i in range(0, len(some), 1000): db.c.bulk_write([pymongo.UpdateOne({"_id": int(x)}, {"$set": {"e": binary(X[y])}}) for x, y in zip(some[i:i + 1000], other[i:i + 1000])], ordered=False)
        wrote = time.time() - t; X[some] = X[other].copy(); truth_of["top 10"] = truth("top 10"); ready(db); settled = time.time() - t - wrote
        time.sleep(3); note("after a third has changed", {**tuned(db, "top 10", truth_of["top 10"]), "writing s": round(wrote, 1), "until found s": round(settled, 2)})
    if "memory" in only and a.pids:
        own = lambda pid, key: int(next(l for l in open(f"/proc/{pid}/status") if l.startswith(key)).split()[1]) / 1024
        note("memory", {"own MB": round(sum(own(x, "RssAnon") for x in a.pids.split(","))), "with files MB": round(sum(own(x, "VmRSS") for x in a.pids.split(",")))})
