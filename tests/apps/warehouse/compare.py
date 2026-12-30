"""Runs one thing on both servers and says where the answers differ."""
import datetime as dt, math, time
import pymongo
from bson import Decimal128
from bson.codec_options import CodecOptions, DatetimeConversion
from pymongo.errors import PyMongoError

OPT = CodecOptions(tz_aware=True, datetime_conversion=DatetimeConversion.DATETIME_AUTO)
PORTS = {"mongo": 27117, "kalki": 27118}


def client(name, **k): return pymongo.MongoClient("127.0.0.1", PORTS[name], directConnection=True, **k)
def database(name, db): return client(name).get_database(db, codec_options=OPT)


def key(x):
    """Something to put documents without an order in one, whatever they hold. Numbers are rounded, so that last digits don't matter."""
    if isinstance(x, dict): return "{" + ",".join(f"{k}:{key(v)}" for k, v in sorted(x.items())) + "}"
    if isinstance(x, list): return "[" + ",".join(map(key, x)) + "]"
    if isinstance(x, float): return f"{x:.6g}"
    return repr(x)


def same(a, b, path=""):
    """None, or the first place where the two differ. Doubles may differ in their last digits, fields may have another order."""
    if type(a) is not type(b): return f"{path}: type {a!r:.90} | {b!r:.90}"
    if isinstance(a, dict):
        if set(a) != set(b): return f"{path}: fields only mongo {sorted(set(a) - set(b))} only kalki {sorted(set(b) - set(a))}"
        for k in a:
            if r := same(a[k], b[k], f"{path}.{k}"): return r
        return None
    if isinstance(a, list):
        if len(a) != len(b): return f"{path}: length {len(a)} | {len(b)}"
        for i, (x, y) in enumerate(zip(a, b)):
            if r := same(x, y, f"{path}[{i}]"): return r
        return None
    if isinstance(a, float) and (a == b or math.isnan(a) and math.isnan(b) or math.isclose(a, b, rel_tol=1e-9, abs_tol=1e-9)): return None
    if isinstance(a, Decimal128): return None if str(a) == str(b) else f"{path}: {a} | {b}"
    return None if a == b else f"{path}: {a!r:.120} | {b!r:.120}"


def run(f, db):
    t = time.perf_counter()
    try: r = f(db)
    except PyMongoError as e:
        d = getattr(e, "details", None) or {}
        r = {"error": d.get("code"), "msg": str(d.get("errmsg", e))[:300], "exc": type(e).__name__}
    return r, time.perf_counter() - t


def bags(x):
    """$addToSet gives its values in any order: lists under names that begin with "set" are sorted."""
    if isinstance(x, dict): return {k: sorted(v, key=key) if isinstance(v, list) and k.startswith("set") else bags(v) for k, v in x.items()}
    return [bags(v) for v in x] if isinstance(x, list) else x


class Pair:
    def __init__(self, name): self.dbs = [database(s, name) for s in PORTS]; self.n = 0; self.diffs = []; self.times = {}
    def do(self, name, f, ordered=True):
        self.n += 1
        (a, ta), (b, tb) = (run(f, d) for d in self.dbs)
        self.times.setdefault(name, []).append((ta, tb))
        if isinstance(a, list) and isinstance(b, list):
            a, b = bags(a), bags(b)
            if not ordered: a, b = sorted(a, key=key), sorted(b, key=key)
        if isinstance(a, dict) and isinstance(b, dict) and "error" in a and "error" in b and a["error"] == b["error"]: return a, b
        if d := same(a, b): self.diffs.append((name, d)); print(f"DIFF {name}: {d}"[:700], flush=True)
        return a, b
