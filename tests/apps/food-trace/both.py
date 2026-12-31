"""Sends the same command to both servers and compares the replies to the byte."""
import json, os, re
import bson, pymongo
from bson.raw_bson import RawBSONDocument
from bson.codec_options import CodecOptions, DatetimeConversion
from bson import json_util

RAW = CodecOptions(document_class=RawBSONDocument)
MONGO, KALKI = os.environ.get("MONGODB", "mongodb://127.0.0.1:27117"), os.environ.get("KALKIDB", "mongodb://127.0.0.1:27118")
NOISE = {"$clusterTime", "operationTime", "electionId", "opTime", "lsid"}

def show(x, n=600):
    s = json.dumps(x, default=json_util.default, ensure_ascii=False) if not isinstance(x, str) else x
    return s if len(s) <= n else s[:n] + f"... ({len(s)})"
def plain(raw): return bson.decode(raw, CodecOptions(tz_aware=True, datetime_conversion=DatetimeConversion.DATETIME_AUTO, unicode_decode_error_handler="replace"))

def loose(x):
    """With the items of all arrays in one order, for answers that hold arrays without one."""
    return {k: loose(v) for k, v in x.items()} if isinstance(x, dict) else sorted((loose(v) for v in x), key=repr) if isinstance(x, list) else x

class Side:
    def __init__(self, uri): self.c = pymongo.MongoClient(uri, directConnection=True, retryWrites=False, retryReads=False, maxPoolSize=100)
    def run(self, db, cmd, session=None):
        """The reply without what differs between any two servers: a list of (name, bytes), or the error."""
        try: r = self.c[db].command(cmd, codec_options=RAW, session=session, check=False)
        except pymongo.errors.PyMongoError as e: return {"broken": f"{type(e).__name__}: {e}"[:300]}
        d = plain(r.raw)
        for k in NOISE: d.pop(k, None)
        if d.get("ok") == 1 and "cursor" in d and "firstBatch" in d["cursor"]:
            docs = [bytes(x.raw) for x in r["cursor"]["firstBatch"]]; cid = d["cursor"]["id"]; ns = d["cursor"]["ns"]
            while cid:
                m = self.c[db].command({"getMore": bson.Int64(cid), "collection": ns.split(".", 1)[1]}, codec_options=RAW, session=session, check=False)
                if m["ok"] != 1: e = plain(m.raw); return {"code": e.get("code"), "errmsg": e.get("errmsg"), "labels": e.get("errorLabels")}
                docs += [bytes(x.raw) for x in m["cursor"]["nextBatch"]]; cid = m["cursor"]["id"]
            return {"docs": docs}
        if d.get("ok") != 1: return {"code": d.get("code"), "errmsg": d.get("errmsg"), "labels": d.get("errorLabels")}
        return {"reply": bson.encode(d)}

class Both:
    def __init__(self, db, out=None):
        self.db, self.a, self.b = db, Side(MONGO), Side(KALKI)
        self.n = 0; self.diffs = []; self.kinds = {}; self.errors = {}; self.empty = {}; self.out = out and open(out, "w")
    def each(self, f): return f(self.a.c[self.db]), f(self.b.c[self.db])
    def __call__(self, name, cmd, order=True, session=(None, None), db=None, words=False):
        """order=False: the command leaves the order of documents open; None: that of arrays too. Returns MongoDB's answer."""
        x, y = self.a.run(db or self.db, cmd, session[0]), self.b.run(db or self.db, cmd, session[1])
        self.n += 1
        if "code" in x: self.errors[(name, x["code"], x["errmsg"][:90])] = self.errors.get((name, x["code"], x["errmsg"][:90]), 0) + 1
        elif not x.get("docs", 1): self.empty[name] = self.empty.get(name, 0) + 1
        d = self.differ(x, y, order, words)
        if d:
            self.kinds[(name, d[0])] = self.kinds.get((name, d[0]), 0) + 1; self.diffs.append((name, cmd, d))
            if self.out: self.out.write(show({"name": name, "cmd": cmd, "diff": d}, 1 << 20) + "\n"); self.out.flush()
        return x
    def differ(self, x, y, order, words=False):
        if x == y: return None
        if "broken" in x or "broken" in y: return "broken", show(x), show(y)
        if "code" in x or "code" in y:
            if x.get("code") == y.get("code") and x.get("labels") == y.get("labels"): return ("words", x["errmsg"], y["errmsg"]) if words else None
            return "error", show({k: v for k, v in x.items() if k != "docs"} if "code" in x else f"{len(x.get('docs', []))} docs"), show({k: v for k, v in y.items() if k != "docs"} if "code" in y else f"{len(y.get('docs', []))} docs")
        if "docs" in x and "docs" in y:
            p, q = x["docs"], y["docs"]
            if order is None: p, q = [[bson.encode(loose(plain(d))) for d in z] for z in (p, q)]
            if not order: p, q = sorted(p), sorted(q)
            if p == q: return None
            if len(p) != len(q): return "count", len(p), len(q), show([plain(d) for d in p if d not in q][:2]), show([plain(d) for d in q if d not in p][:2])
            if sorted(p) == sorted(q): return "order", show([plain(d).get("_id") for d in p][:12]), show([plain(d).get("_id") for d in q][:12])
            u, v = next((u, v) for u, v in zip(p, q) if u != v); u, v = plain(u), plain(v)
            if u == v: return "form", show(u), show(v)          # the order of fields, or the types of numbers
            return "value", show({k: w for k, w in u.items() if k == "_id" or v.get(k, "missing") != w}), show({k: w for k, w in v.items() if k == "_id" or u.get(k, "missing") != w})
        if "reply" in x and "reply" in y and not words:
            p, q = plain(x["reply"]), plain(y["reply"])
            for z in (p, q): [e.pop("errmsg", 0) for e in z.get("writeErrors", [])]
            if bson.encode(p) == bson.encode(q): return None
        return "reply", show(plain(x["reply"]) if "reply" in x else x.keys().__str__()), show(plain(y["reply"]) if "reply" in y else y.keys().__str__())
    def stored(self, colls=None):
        """Compares all that is stored, to the byte, and the indexes."""
        names = colls or sorted(set(self.a.c[self.db].list_collection_names()) | set(self.b.c[self.db].list_collection_names()))
        for c in names:
            if c.startswith("system."): continue
            self("stored " + c, {"find": c, "sort": {"_id": 1}, "batchSize": 5000} if c != "readings" else {"find": c, "sort": {"_id": 1}, "projection": {"_id": 1, "at": 1, "m.lot": 1, "m.dev": 1, "x": {"t": "$t", "door": "$door"}}}); self("indexes " + c, {"listIndexes": c}, order=False)
    def report(self):
        print(f"{self.n} answers compared, {len(self.diffs)} differ")
        if os.environ.get("ERRORS"): [print("  error on both", k, n) for k, n in self.errors.items()]; print("  empty", self.empty)
        shown = set()
        for (n, c, d) in self.diffs:
            if (n, d[0]) in shown: continue
            shown.add((n, d[0])); print(f"\n== {n}: {d[0]} x{self.kinds[(n, d[0])]}\n   {show(c, 1500)}"); [print("   |", show(x, 900)) for x in d[1:]]
        return len(self.diffs)
