"""One command for both servers, and a strict comparison of the two answers: order of fields, types of numbers, codes and texts of errors."""
import collections, json, math, os, re, time
import pymongo
from bson import Binary, Code, Decimal128, Int64, ObjectId, Regex, Timestamp, json_util
from bson.son import SON
from bson.codec_options import CodecOptions, DatetimeConversion

MONGODB = os.environ.get("MONGODB", "mongodb://127.0.0.1:27131/?directConnection=true")
KALKIDB = os.environ.get("KALKIDB_URI", "mongodb://127.0.0.1:27231/?directConnection=true")
CODEC = CodecOptions(document_class=SON, tz_aware=False, datetime_conversion=DatetimeConversion.DATETIME_AUTO)
CLOCK = {"$clusterTime", "operationTime", "electionId", "opTime"}  # each server's own


def client(uri, **more):
    return pymongo.MongoClient(uri, document_class=SON, retryWrites=False, serverSelectionTimeoutMS=20000, **more)


def plain(v, digits=None):
    """The value as nested tuples that are equal only if the BSON is. digits rounds doubles, for sums that depend on the order of adding."""
    if isinstance(v, dict):
        return ("{}",) + tuple((k, plain(x, digits)) for k, x in v.items())
    if isinstance(v, list):
        return ("[]",) + tuple(plain(x, digits) for x in v)
    if isinstance(v, bool) or v is None:
        return v if v is None else ("bool", v)
    if isinstance(v, Int64):
        return ("long", int(v))
    if isinstance(v, int):
        return ("int", v)
    if isinstance(v, float):
        return ("double", repr(v) if digits is None or not math.isfinite(v) else f"{v:.{digits}g}")
    if isinstance(v, Decimal128):
        return ("decimal", str(v))
    if isinstance(v, Binary):
        return ("bin", v.subtype, bytes(v))
    if isinstance(v, bytes):
        return ("bin", 0, v)
    if isinstance(v, Regex):
        return ("regex", v.pattern, v.flags)
    return (type(v).__name__, str(v))


def loose(p):
    """Without the order of fields and the kinds of numbers."""
    if isinstance(p, tuple) and p and p[0] == "{}":
        return ("{}", frozenset((k, loose(x)) for k, x in p[1:]))
    if isinstance(p, tuple) and p and p[0] == "[]":
        return ("[]",) + tuple(loose(x) for x in p[1:])
    if isinstance(p, tuple) and p and p[0] in ("int", "long", "double"):
        return ("n", float(p[1]))
    return p


def show(v, n=600):
    s = json_util.dumps(v, default=str) if not isinstance(v, str) else v
    return s if len(s) <= n else s[:n] + f"... ({len(s)})"


class Side:
    def __init__(self, name, uri, db):
        self.name, self.c = name, client(uri)
        self.db = self.c[db]

    def run(self, cmd, session=None, db=None):
        """The reply with all batches of its cursor, or the error's reply."""
        d = self.c[db] if db else self.db
        try:
            r = d.command(SON(cmd), session=session, codec_options=CODEC, check=False)
            if "cursor" in r:
                c = r["cursor"]
                rows = list(c.pop("firstBatch"))
                ns = c["ns"].split(".", 1)
                while c["id"]:
                    m = self.c[ns[0]].command(SON([("getMore", Int64(c["id"])), ("collection", ns[1])]), session=session, codec_options=CODEC, check=False)
                    if not m.get("ok"):
                        return {"rows": len(rows), **{k: x for k, x in m.items() if k not in CLOCK}}
                    rows += m["cursor"]["nextBatch"]
                    c["id"] = m["cursor"]["id"]
                return SON([("rows", rows), ("ok", r["ok"])])
        except pymongo.errors.PyMongoError as e:
            return {"driver": type(e).__name__, "text": str(e)[:300]}
        return SON((k, x) for k, x in r.items() if k not in CLOCK)


class Pair:
    def __init__(self, db, fresh=True, out=None):
        self.name = db
        self.m, self.k = Side("mongodb", MONGODB, db), Side("kalkidb", KALKIDB, db)
        if fresh:
            for s in (self.m, self.k):
                s.c.drop_database(db)
        self.count, self.kinds, self.times = 0, collections.OrderedDict(), []
        self.out = open(out, "w") if out else None

    def do(self, what, cmd, sessions=(None, None), sort=False, digits=None, db=None):
        """Runs cmd on both and compares. sort: the order of rows is not said by the command. Returns MongoDB's reply."""
        cmd = cmd if isinstance(cmd, SON) else SON(cmd)
        t0 = time.perf_counter()
        a = self.m.run(cmd, sessions[0], db)
        t1 = time.perf_counter()
        b = self.k.run(cmd, sessions[1], db)
        t2 = time.perf_counter()
        self.times.append((what, t1 - t0, t2 - t1))
        self.compare(what, cmd, a, b, sort, digits)
        return a

    def compare(self, what, cmd, a, b, sort=False, digits=None):
        self.count += 1
        for x in (a, b):
            if "errmsg" in x:
                x["errmsg"] = re.sub(r"[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}", "UUID", x["errmsg"])
        pa, pb = plain(a, digits), plain(b, digits)
        if pa == pb:
            return True
        if sort and isinstance(a.get("rows"), list) and isinstance(b.get("rows"), list):
            ra, rb = (sorted((plain(x, digits) for x in r["rows"]), key=repr) for r in (a, b))
            if ra == rb:
                return True
        kind = self.kind(a, b, pa, pb)
        k = (what, kind)
        self.kinds.setdefault(k, [0, cmd, a, b])[0] += 1
        if self.kinds[k][0] == 1 or self.out:
            text = {"what": what, "kind": kind, "cmd": show(cmd, 6000), "mongodb": show(a, 3000), "kalkidb": show(b, 3000)}
            if self.out:
                self.out.write(json.dumps(text) + "\n")
                self.out.flush()
        return False

    @staticmethod
    def kind(a, b, pa, pb):
        ca, cb = (r.get("code") or (r.get("writeErrors") or [{}])[0].get("code") for r in (a, b))
        if ca != cb:
            return f"code {ca} / {cb}"
        if ca:
            return f"words of {ca}"
        if loose(pa) == loose(pb):
            return "order of fields or kind of number"
        if isinstance(a.get("rows"), list) and isinstance(b.get("rows"), list):
            if len(a["rows"]) != len(b["rows"]):
                return "number of rows"
            if sorted(map(repr, pa[1][1][1:])) == sorted(map(repr, pb[1][1][1:])):
                return "order of rows"
        return "values"

    def stored(self, collections_=None, digits=None):
        """All documents and indexes of both."""
        names = [sorted(x["name"] for x in s.db.list_collections() if not x["name"].startswith("system.") and x["type"] != "view") for s in (self.m, self.k)]
        self.compare("collections", {}, {"n": names[0]}, {"n": names[1]})
        for n in collections_ or names[0]:
            self.do(f"stored {n}", {"find": n, "sort": {"_id": 1}}, digits=digits)
            self.do(f"indexes {n}", {"listIndexes": n}, sort=True)

    def report(self, slow=3, least=0.02):
        for (what, kind), (n, cmd, a, b) in self.kinds.items():
            print(f"\n## {what}: {kind}  ({n} times)\n  cmd     {show(cmd, 900)}\n  mongodb {show(a)}\n  kalkidb {show(b)}")
        sums = collections.defaultdict(lambda: [0, 0.0, 0.0])
        for w, a, b in self.times:
            s = sums[w]
            s[0] += 1; s[1] += a; s[2] += b
        for w, (n, a, b) in sorted(sums.items(), key=lambda x: -x[1][2]):
            if b > slow * a and b > least:
                print(f"slow: {w}: {n} times, mongodb {a / n * 1000:.1f} ms, kalkidb {b / n * 1000:.1f} ms")
        print(f"\n{self.name}: {self.count} answers compared, {sum(x[0] for x in self.kinds.values())} differ, of {len(self.kinds)} kinds; "
              f"mongodb {sum(x[1] for x in self.times):.1f} s, kalkidb {sum(x[2] for x in self.times):.1f} s")
