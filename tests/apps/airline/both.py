"""Runs the same thing on both servers and compares every reply to every command on the way."""
import json, os, time
from collections import Counter
from concurrent.futures import ThreadPoolExecutor
import bson
from bson import json_util
from bson.codec_options import CodecOptions, DatetimeConversion
from bson.raw_bson import RawBSONDocument
from pymongo import MongoClient, monitoring
from pymongo.errors import PyMongoError

NOISE = {"operationTime", "$clusterTime", "electionId", "opTime", "lastCommittedOpTime", "recoveryToken", "atClusterTime", "topologyVersion", "$configServerState"}
def clean(x):
    if isinstance(x, dict): return {k: (1 if v else 0) if k == "id" and "ns" in x else clean(v) for k, v in x.items() if k not in NOISE}
    return [clean(v) for v in x] if isinstance(x, list) else x
class Tape(monitoring.CommandListener):
    def __init__(self): self.events, self.open = [], {}
    def started(self, e): self.open[e.request_id] = {k: v for k, v in e.command.items() if k not in ("lsid", "$clusterTime", "$db", "readConcern")}
    def succeeded(self, e): self.events.append((self.open.pop(e.request_id, None), clean(e.reply), e.duration_micros))
    def failed(self, e): self.events.append((self.open.pop(e.request_id, None), {"FAILED": clean(e.failure)}, e.duration_micros))
def raw(x): return bson.encode({"x": x})
def rows(r): c = r.get("cursor") if isinstance(r, dict) else None; return None if not c else c.get("firstBatch", c.get("nextBatch"))
def tidy(x): return {k: tidy(x[k]) for k in sorted(x)} if isinstance(x, dict) else [tidy(v) for v in x] if isinstance(x, list) else x
def loose(x):
    """Without what neither server promises: the last digits of doubles, 1 or 1.0, the order of fields."""
    if isinstance(x, dict): return {k: loose(x[k]) for k in sorted(x)}
    if isinstance(x, list): return [loose(v) for v in x]
    if isinstance(x, float): return float(f"{x:.11g}")
    if isinstance(x, int) and not isinstance(x, bool): return float(x) if abs(x) < 1 << 53 else int(x)
    return x
def compare(a, b):
    """None if equal, else the kind of difference."""
    if raw(a) == raw(b): return None
    x, y = rows(a), rows(b)
    if x is not None and y is not None and len(x) == len(y) and sorted(map(raw, x)) == sorted(map(raw, y)): return "order of rows"
    if raw(tidy(a)) == raw(tidy(b)): return "order of fields"
    if raw(loose(a)) == raw(loose(b)): return "types of numbers or last digits"
    if "FAILED" in a and "FAILED" in b: return "words of an error" if a["FAILED"].get("code") == b["FAILED"].get("code") else "code of an error"
    return "ANSWER"

class Both:
    def __init__(self, uris, make, out=os.environ.get("OUT", "/tmp/airline-differences.jsonl")):
        self.tapes = [Tape(), Tape()]; self.pool = ThreadPoolExecutor(2); self.kinds, self.refused, self.n, self.out, self.time = Counter(), Counter(), 0, open(out, "w"), {}
        self.e = [make(MongoClient(u, event_listeners=[t], tz_aware=True, datetime_conversion=DatetimeConversion.DATETIME_AUTO)) for u, t in zip(uris, self.tapes)]
    def __call__(self, what, f, tell=True):
        for t in self.tapes: t.events.clear()
        def go(e):
            t0 = time.perf_counter()
            try: r = f(e)
            except PyMongoError as x: r = f"{type(x).__name__} {getattr(x, 'code', None)}"
            return r, time.perf_counter() - t0
        (r0, t0), (r1, t1) = self.pool.map(go, self.e); k = self.time.setdefault(what, [0, 0, 0]); k[0] += 1; k[1] += t0; k[2] += t1
        a, b = (t.events for t in self.tapes)
        if isinstance(r0, str) and "Failure" in r0: self.refused[f"{what}: {r0}"] += 1
        if len(a) != len(b) and tell: self.tell(what, "NUMBER OF COMMANDS", [next(iter(x[0])) for x in a], [next(iter(x[0])) for x in b], None)
        for (c, x, _), (_, y, _) in zip(a, b):
            self.n += 1; d = compare(x, y)
            if d == "order of rows" and "sort" not in str(c): continue
            if d and tell: self.tell(what, d, x, y, c)
        if tell and raw(r0 if isinstance(r0, dict) else [r0]) != raw(r1 if isinstance(r1, dict) else [r1]) and not isinstance(r0, list): self.tell(what, "RESULT", r0, r1, None)
        self.same = raw(clean(r0) if isinstance(r0, dict) else [r0]) == raw(clean(r1) if isinstance(r1, dict) else [r1]) and not isinstance(r0, str); return r0, r1
    def bag(self, what, f, command):
        """Compares whole results as bags: for questions whose sort leaves the order partly open."""
        x, y = self(what, f, False)
        if isinstance(x, str) or isinstance(y, str):
            if x != y: self.tell(what, "ERROR", x if isinstance(x, str) else f"{len(x)} rows", y if isinstance(y, str) else f"{len(y)} rows", command)
            return
        for name, how in (("ANSWER", loose), ("types of numbers", tidy), ("order of fields", lambda v: v)):
            a, b = Counter(raw(how(v)) for v in x), Counter(raw(how(v)) for v in y)
            if a != b: d = lambda p, q: [bson.decode(k)["x"] for k in list((p - q))[:2]]; self.tell(what, name, d(a, b), d(b, a), command); return
    def tell(self, what, kind, a, b, c):
        k = f"{what}: {kind}"; self.kinds[k] += 1
        if self.kinds[k] <= 6: self.out.write(json_util.dumps({"what": what, "kind": kind, "command": c, "mongodb": a, "kalkidb": b}) + "\n"); self.out.flush()
    def data(self, name):
        """Compares all documents, options and indexes of a database."""
        for c in sorted(self.e[0].client[name].list_collection_names()):
            if c.startswith("system."): continue
            x, y = ({raw(d["_id"]): d for d in e.client[name][c].find()} for e in self.e)
            for k in x.keys() | y.keys():
                d = "missing" if k not in x or k not in y else compare(x[k], y[k])
                if d: self.tell(f"stored in {c}", d, x.get(k), y.get(k), None)
            i, j = ([dict(v) for v in e.client[name][c].list_indexes()] if c != "board" else [] for e in self.e)
            if raw(i) != raw(j): self.tell(f"indexes of {c}", "ANSWER", i, j, None)
        i, j = (sorted(({k: v for k, v in x.items() if k != "info"} for x in e.client[name].list_collections()), key=lambda x: x["name"]) for e in self.e)
        if raw(i) != raw(j): self.tell("collections", "ANSWER", i, j, None)
    def end(self):
        print(f"{self.n} replies compared, {sum(self.kinds.values())} differ")
        for k, n in self.kinds.most_common(): print(f"  {n:5} {k}")
        if self.refused: print("refused by both or by MongoDB:", dict(self.refused.most_common(12)))
        return bool(self.kinds)
