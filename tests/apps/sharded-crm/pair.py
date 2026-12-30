"""Runs the same function on both databases and compares what comes back."""
import collections, concurrent.futures as cf, datetime, math, random, re, sys, time
import bson
from bson import Decimal128, Int64, ObjectId, Timestamp, Binary
from bson.son import SON
from pymongo.errors import PyMongoError, BulkWriteError

NAMES = ("kalki", "mongo")

def plain(v, order=False):
    """A value that can be compared: fields sorted unless `order`, numbers with their type, floats without their last digits."""
    if isinstance(v, dict):
        items = [(k, plain(x, order)) for k, x in v.items()]
        return {k: x for k, x in (items if order else sorted(items, key=lambda i: str(i[0])))}
    if isinstance(v, (list, tuple)): return [plain(x, order) for x in v]
    if isinstance(v, bool) or v is None: return v
    if isinstance(v, float): return v if math.isnan(v) or math.isinf(v) else float(f"{v:.10g}")
    if isinstance(v, Int64): return int(v)
    if isinstance(v, (Timestamp,)): return "ts"
    return v

def failure(e):
    d = getattr(e, "details", None) or {}
    out = {"error": getattr(e, "code", None), "type": type(e).__name__}
    if e._error_labels: out["labels"] = sorted(e._error_labels)
    if isinstance(e, BulkWriteError):
        out["writeErrors"] = [{k: w.get(k) for k in ("index", "code", "keyPattern", "keyValue")} for w in d.get("writeErrors", [])]
        out.update({k: d.get(k) for k in ("nInserted", "nMatched", "nModified", "nRemoved", "nUpserted")})
        words = [w.get("errmsg") for w in d.get("writeErrors", [])]
    else:
        words = d.get("errmsg") or str(e)
        out.update({k: d[k] for k in ("keyPattern", "keyValue") if k in d})
    return plain(out), words

class Pair:
    def __init__(self, clients, verbose=False):
        self.c, self.diffs, self.words, self.n, self.t = clients, [], [], 0, collections.defaultdict(lambda: [0, 0, 0])
        self.pool = cf.ThreadPoolExecutor(2); self.verbose = verbose; self.errors = collections.Counter()
    def one(self, name, fn, what=None, note=None):
        t = time.perf_counter()
        try: r = fn(self.c[name]), None
        except PyMongoError as e: r = failure(e)
        except (AttributeError, KeyError, IndexError, TypeError) as e: r = {"error": repr(e), "type": "here"}, None      # an answer without what this program expects
        if time.perf_counter() - t > 5: print(f"{name} took {time.perf_counter() - t:.0f} s for {what} {str(note)[:200]}", flush=True)
        return *r, time.perf_counter() - t
    def do(self, what, fn, sort=False, order=False, note=None, codes_only=False):
        """fn(client) on both. Returns KalkiDB's answer. sort: documents in any order. order: field order counts."""
        self.n += 1
        got = dict(zip(NAMES, self.pool.map(lambda n: self.one(n, fn, what, note), NAMES)))
        vals = {}
        for n in NAMES:
            v = plain(got[n][0], order)
            if sort and isinstance(v, list): v = sorted(v, key=repr)
            if codes_only and isinstance(v, dict) and "error" in v: v = {"error": v["error"]}
            vals[n] = v
        t = self.t[what]; t[0] += 1; t[1] += got["kalki"][2]; t[2] += got["mongo"][2]
        a, b = vals["kalki"], vals["mongo"]
        if isinstance(b, dict) and "type" in b and "error" in b: self.errors[(what, b["error"])] += 1
        if repr(a) != repr(b) and not same(a, b):
            self.diffs.append((self.n, what, note, a, b, got["kalki"][1], got["mongo"][1]))
            if self.verbose: show(self.diffs[-1])
        elif got["kalki"][1] != got["mongo"][1]: self.words.append((what, note, got["kalki"][1], got["mongo"][1]))
        return got["kalki"][0]
    def report(self, most=40, times=False):
        by = collections.Counter(d[1] for d in self.diffs)
        print(f"{self.n} answers compared, {len(self.diffs)} differ {dict(by)}, {len(self.words)} errors with other words")
        print("refused by MongoDB:", dict(self.errors.most_common(12)))
        if times:
            for w, (n, k, m) in sorted(self.t.items(), key=lambda i: -i[1][1] / max(i[1][2], 1e-9)): print(f"  {w:34} {n:5} times, KalkiDB {k / n * 1000:8.2f} ms, MongoDB {m / n * 1000:8.2f} ms")

def same(a, b):
    if type(a) is not type(b): return False
    if isinstance(a, dict): return a.keys() == b.keys() and all(same(a[k], b[k]) for k in a)
    if isinstance(a, list): return len(a) == len(b) and all(map(same, a, b))
    if isinstance(a, float): return a == b or (math.isnan(a) and math.isnan(b)) or abs(a - b) <= 1e-9 * max(abs(a), abs(b))
    return a == b

def show(d, width=700):
    n, what, note, a, b, wa, wb = d
    print(f"\n--- {n} {what} {str(note)[:1200] if note is not None else ''}")
    la, lb = (x[0] if isinstance(x, list) and x else x for x in (a, b))
    if isinstance(la, dict) and isinstance(lb, dict) and "chunks" in la and "chunks" in lb:
        print("  only KalkiDB:", [x for x in la["chunks"] if x not in lb["chunks"]][:6], "\n  only MongoDB:", [x for x in lb["chunks"] if x not in la["chunks"]][:6])
        if a is not la and a[1:] != b[1:]: print(f"  and {a[1:]}\n  or  {b[1:]}")
    elif isinstance(a, list) and isinstance(b, list) and len(a) + len(b) > 4:
        ra, rb = [repr(x) for x in a], [repr(x) for x in b]
        ca, cb = collections.Counter(ra), collections.Counter(rb)
        print(f"  lengths {len(a)} / {len(b)}; same content in another order" if ca == cb else f"  lengths {len(a)} / {len(b)}")
        for i, (x, y) in enumerate(zip(ra + [None] * len(rb), rb + [None] * len(ra))):
            if x != y: print(f"  first at {i}:\n   KalkiDB {str(x)[:width]}\n   MongoDB {str(y)[:width]}"); break
    else: print(f"  KalkiDB {str(a)[:width]}\n  MongoDB {str(b)[:width]}")
    if wa or wb: print(f"  words: {str(wa)[:300]}\n     and {str(wb)[:300]}")

def layout(c, ns, names=True):
    """Where the chunks of a collection are, as the config servers say. A new hashed collection is dealt out in any order: names=False leaves the shards out."""
    d = c.config.collections.find_one({"_id": ns})
    if not d: return None
    key = {k: d.get(k) for k in ("key", "unique", "noBalance", "unsplittable", "defaultCollation", "timeseriesFields") if k in d}
    return {"collection": plain(key, True), "chunks": [plain({k: x.get(k) for k in ("min", "max", "shard", "jumbo") if x.get(k) not in (None, False) and (names or k != "shard")}, True) for x in c.config.chunks.find({"uuid": d["uuid"]}).sort("min", 1)]}
