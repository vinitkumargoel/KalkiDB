"""Both servers, and a comparison of what they answer: values, types of numbers, the digits of decimals, codes and words of errors."""
import datetime as dt, decimal, json, math, os, re, time
import pymongo
from bson import Decimal128, Int64, ObjectId
from bson.codec_options import CodecOptions, DatetimeConversion
from pymongo.errors import BulkWriteError, OperationFailure, PyMongoError

UTC = dt.timezone.utc
OPT = CodecOptions(tz_aware=True, datetime_conversion=DatetimeConversion.DATETIME_AUTO)
URIS = [os.environ.get("MONGODB", "mongodb://127.0.0.1:27501/?directConnection=true"), os.environ.get("KALKIDB", "mongodb://127.0.0.1:27502/?directConnection=true")]
D = lambda x: Decimal128(str(x))


def both(name): return [pymongo.MongoClient(u).get_database(name, codec_options=OPT) for u in URIS]


def equal_numbers(a, b):
    """The same value, or decimals and doubles that agree in 14 digits: groups and minima may show either of two equal numbers, and sums depend on the order."""
    n = [x.to_decimal() if isinstance(x, Decimal128) else decimal.Decimal(x) if isinstance(x, (int, float)) and not isinstance(x, bool) else None for x in (a, b)]
    if None in n or not all(x.is_finite() for x in n): return False
    with decimal.localcontext(decimal.Context(prec=60, Emax=99999, Emin=-99999)): return abs(n[0] - n[1]) <= max(abs(n[0]), abs(n[1])) * decimal.Decimal("1e-13")


def differ(a, b, path=""):
    """None, or where a (MongoDB) and b (KalkiDB) differ. "~" begins what only rounding or the order of fields can explain."""
    if type(a) is not type(b) and equal_numbers(a, b): return f"~{path}: {type(a).__name__} {a!r} | {type(b).__name__} {b!r}"
    if type(a) is not type(b): return f"{path}: {type(a).__name__} {a!r:.120} | {type(b).__name__} {b!r:.120}"
    if isinstance(a, dict):
        if set(a) != set(b): return f"{path}: only MongoDB has {sorted(set(a) - set(b), key=str)}, only KalkiDB {sorted(set(b) - set(a), key=str)}"
        soft = f"~{path}: order {list(a)} | {list(b)}" if list(a) != list(b) else None
        for k in a:
            if r := differ(a[k], b[k], f"{path}.{k}"):
                if r[0] != "~": return r
                soft = soft or r
        return soft
    if isinstance(a, (list, tuple)):
        if len(a) != len(b): return f"{path}: {len(a)} items | {len(b)}"
        soft = None
        for i, (x, y) in enumerate(zip(a, b)):
            if r := differ(x, y, f"{path}[{i}]"):
                if r[0] != "~": return r
                soft = soft or r
        return soft
    if isinstance(a, float):
        if a == b and math.copysign(1, a) == math.copysign(1, b) or a != a and b != b: return None
        return f"{'~' if math.isclose(a, b, rel_tol=1e-9, abs_tol=1e-9) else ''}{path}: {a!r} | {b!r}"
    if isinstance(a, Decimal128): return None if a.bid == b.bid else f"{'~' if equal_numbers(a, b) else ''}{path}: decimal {a} | {b}"
    return None if a == b else f"{path}: {a!r:.200} | {b!r:.200}"


def answer(f, db):
    try: return f(db)
    except BulkWriteError as e:
        return {"bulk": [{k: x.get(k) for k in ("index", "code", "errmsg", "keyValue", "errInfo")} for x in e.details["writeErrors"]], **{k: v for k, v in e.details.items() if k.startswith("n")}}
    except OperationFailure as e:
        d = e.details or {}
        return {"error": e.code, "name": d.get("codeName"), "words": d.get("errmsg"), "labels": sorted(d.get("errorLabels", []))}


class Pair:
    def __init__(self, name, fresh=True):
        self.name, self.dbs, self.n, self.found, self.soft, self.times = name, both(name), 0, [], [], {}
        if fresh:
            for d in self.dbs: d.client.drop_database(name)

    def do(self, what, f, order=True):
        """Runs f on both, keeps what differs, and returns MongoDB's answer. order=False: the documents may come in any order."""
        self.n += 1; out = []
        for i, d in enumerate(self.dbs):
            t = time.perf_counter(); r = answer(f, d); took = time.perf_counter() - t
            if not order and isinstance(r, list): r = sorted(r, key=lambda x: repr(x.get("_id")) + repr(sorted(map(repr, x.items()))) if isinstance(x, dict) else repr(x))
            out.append(r); self.times.setdefault(what, [0, 0])[i] += took
        if r := differ(*out): (self.soft if r[0] == "~" else self.found).append((what, r, out))
        return out[0]

    def same_data(self, skip=()):
        for c in sorted(set(self.dbs[0].list_collection_names()) | set(self.dbs[1].list_collection_names())):
            if c.startswith("system.") or c in skip: continue
            self.do(f"all of {c}", lambda d: list(d[c].find()), order=False)
            self.do(f"indexes of {c}", lambda d: sorted((dict(x) for x in d[c].list_indexes()), key=lambda x: x["name"]))

    def report(self, most=40):
        print(f"{self.name}: {self.n} answers compared, {len(self.found)} differ, {len(self.soft)} more only in last digits or the order of fields")
        for what, r, _ in self.found[:most]: print(f"  {what}  {r[:600]}")
        seen = set()
        for what, r, _ in self.soft:
            if what not in seen and len(seen) < 8: seen.add(what); print(f"  ~ {what}  {r[1:400]}")
        return len(self.found)
