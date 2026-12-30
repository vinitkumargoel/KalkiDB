"""Two servers, one question: runs a command on both, compares the answers to the byte, and keeps each kind of difference once."""
import json, os, re
from collections import Counter
from concurrent.futures import ThreadPoolExecutor
import bson
from bson import json_util
from bson.codec_options import CodecOptions, DatetimeConversion
from pymongo import MongoClient
from pymongo.errors import OperationFailure, PyMongoError

MONGODB = os.environ.get("MONGODB", "mongodb://127.0.0.1:27317"); KALKIDB = os.environ.get("KALKIDB", "mongodb://127.0.0.1:27318")
NOISE = {"operationTime", "$clusterTime", "electionId", "opTime", "lastCommittedOpTime", "recoveryToken", "topologyVersion", "atClusterTime"}
OPTS = CodecOptions(document_class=dict, datetime_conversion=DatetimeConversion.DATETIME_MS, unicode_decode_error_handler="replace")

def connect(uri): return MongoClient(uri, directConnection=True, serverSelectionTimeoutMS=20000, retryReads=False)
def show(x, n=900): s = json_util.dumps(x, ensure_ascii=False); return s if len(s) <= n else s[:n] + f"... ({len(s)})"
def raw(x): return bson.encode({"x": x})

# What only MongoDB refuses or gets wrong: a schema's pattern that stops within a character, names that end with a dot beside a wildcard index
ODD = {12407700, 40353}

def made(x):
    """Ids that a server made for an upsert are not compared."""
    if isinstance(x, dict):
        u = x.get("lastErrorObject", {}).get("upserted") if isinstance(x.get("lastErrorObject"), dict) else None
        if isinstance(u, bson.ObjectId): x = {**x, "lastErrorObject": {**x["lastErrorObject"], "upserted": "made"}, "value": {**x["value"], "_id": "made"} if x.get("value") else x.get("value")}
        if isinstance(x.get("upserted"), list): x = {**x, "upserted": [{**e, "_id": "made"} if isinstance(e["_id"], bson.ObjectId) else e for e in x["upserted"]]}
    return x

def run(db, cmd, session=None):
    """The whole answer of a command, with all batches of its cursor, or its error."""
    try:
        r = db.command(dict(cmd), codec_options=OPTS, session=session)
        if "cursor" in r:
            c = r["cursor"]; rows = c.get("firstBatch", []); ident = c["id"]; coll = c["ns"].split(".", 1)[1]
            while ident:
                m = db.command({"getMore": bson.Int64(ident), "collection": coll}, codec_options=OPTS, session=session)["cursor"]; rows += m["nextBatch"]; ident = m["id"]
            return {"rows": rows}
        return {k: v for k, v in r.items() if k not in NOISE}
    except OperationFailure as e:
        d = {k: v for k, v in (e.details or {}).items() if k not in NOISE}
        return {"error": e.code, "text": d.get("errmsg", str(e)), "details": d}

def plain(t):
    """An error text without what tells only of the inside."""
    t = re.sub(r"(Plan executor error during \w+|Plan ?[Ee]xecutor error during aggregation|Executor error during \w+ command( on namespace)?: \S+|Failed to optimize pipeline|Index build failed: \S+ Collection \S+ \( \S+ \)|collection scan stopped.*?\S+Committed ?) :(: caused by ::)? ?", "", t)
    return re.sub(r"ObjectId\('\w+'\)|UUID\(\S+\)", "ID", t)

def loose(x):
    """Equal for answers that differ only in the order of fields."""
    if isinstance(x, dict): return ("{", *sorted(((k, loose(v)) for k, v in x.items()), key=repr))
    if isinstance(x, list): return ("[", *map(loose, x))
    return raw(x)

def differ(a, b, ordered=False, words=True):
    """None, or the kind of difference between two answers."""
    if "rows" in a and "rows" in b:
        x, y = [raw(r) for r in a["rows"]], [raw(r) for r in b["rows"]]
        if x == y or not ordered and sorted(x) == sorted(y): return None
        if sorted(x) == sorted(y): return "order of rows"
        x, y = sorted(repr(loose(r)) for r in a["rows"]), sorted(repr(loose(r)) for r in b["rows"])
        return "order of fields" if x == y else f"rows"
    if "error" in a or "error" in b:
        if a.get("error") in ODD: return None
        if a.get("error") and b.get("error") and a["error"] != b["error"]: return "which mistake"
        if a.get("error") != b.get("error"): return f"error {a.get('error')} / {b.get('error')}"
        if raw(a["details"].get("errInfo")) != raw(b["details"].get("errInfo")): return "errInfo"
        return "words of error" if words and plain(a["text"]) != plain(b["text"]) else None
    a, b = made(a), made(b)
    if raw(a) == raw(b): return None
    if "writeErrors" in a and "writeErrors" in b:
        s = lambda r: [(w["index"], w["code"], raw(w.get("errInfo")), raw(w.get("keyValue"))) for w in r["writeErrors"]]
        if [w["index"] for w in a["writeErrors"]] == [w["index"] for w in b["writeErrors"]] and [w["code"] for w in a["writeErrors"]] != [w["code"] for w in b["writeErrors"]]: return "which mistake"
        if any(w.get("errInfo", {}).get("details", {}).get("code") in ODD for w in a["writeErrors"]): return None
        if s(a) == s(b) and a.get("n") == b.get("n"):
            return "words of error" if words and [plain(w["errmsg"]) for w in a["writeErrors"]] != [plain(w["errmsg"]) for w in b["writeErrors"]] else None
        return "writeErrors"
    return "order of fields" if loose(a) == loose(b) else "answer"

class One:
    """One server, for load and speed. Same interface as Pair: ask what `both` asks, and transactions."""
    def __init__(self, db): self.db, self.s = db, None
    def both(self, cmd, what="", ordered=False, words=True, **more): return run(self.db, cmd, self.s)
    def begin(self): self.s = self.db.client.start_session(); self.s.start_transaction()
    def end(self, keep=True):
        s, self.s = self.s, None
        try: s.commit_transaction() if keep else s.abort_transaction()
        finally: s.end_session()

class Pair:
    def __init__(self, name, out=None, fresh=True):
        self.clients = [connect(MONGODB), connect(KALKIDB)]; self.dbs = [c[name] for c in self.clients]
        if fresh: [c.drop_database(name) for c in self.clients]
        self.sessions = [None, None]; self.pool = ThreadPoolExecutor(2); self.kinds = Counter(); self.n = 0; self.out = open(out or f"/tmp/{name}.jsonl", "w")
    def ask(self, cmd): self.n += 1; return list(self.pool.map(lambda d: run(d[0], cmd, d[1]), zip(self.dbs, self.sessions)))
    def begin(self): self.sessions = [c.start_session() for c in self.clients]; [s.start_transaction() for s in self.sessions]
    def end(self, keep=True):
        ss, self.sessions = self.sessions, [None, None]; out = []
        for s in ss:
            try: s.commit_transaction() if keep else s.abort_transaction(); out.append(None)
            except PyMongoError as e: out.append(getattr(e, "code", 1))
            s.end_session()
        if out[0] != out[1]: self.tell("commit", f"error {out}", {}, {}, {})
    def both(self, cmd, what="", ordered=False, words=True, **more):
        """Asks both and tells of a difference. Gives MongoDB's answer."""
        a, b = self.ask(cmd); d = differ(a, b, ordered, words)
        if d: self.tell(what or next(iter(cmd)), d, cmd, a, b, **more)
        return a
    def tell(self, what, kind, cmd, a, b, **more):
        k = f"{what}: {kind}"; self.kinds[k] += 1
        if self.kinds[k] <= 25: self.out.write(json_util.dumps({"kind": k, "command": cmd, "mongodb": a, "kalkidb": b, **more}, ensure_ascii=False) + "\n"); self.out.flush()
    def summary(self):
        print(f"{self.n} commands on each, {sum(self.kinds.values())} differences")
        for k, n in self.kinds.most_common(): print(f"  {n:5} {k}")
        return bool(self.kinds)
