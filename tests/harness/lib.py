"""What cases are made of, how one is run on a server, and how two answers are compared."""
import copy, datetime, json, math, os, re, subprocess, threading, time
import bson, pymongo
from bson import Binary, Code, DBRef, Decimal128, Int64, MaxKey, MinKey, ObjectId, Regex, Timestamp
from bson.datetime_ms import DatetimeMS
from bson.raw_bson import RawBSONDocument
from pymongo.errors import AutoReconnect, NetworkTimeout, PyMongoError
import mongodb
from servers import ADMIN
from common.wire import Lost, Refused, Wire

class Ref:
    """A value from the reply of an earlier step: Ref("name.path.0.to.value")."""
    def __init__(self, path): self.path = path
    def __repr__(self): return f"Ref({self.path!r})"

# ---------------------------------------------------------------- comparing values

EPOCH = datetime.datetime(1970, 1, 1)
UNSTABLE = {"$clusterTime", "operationTime", "opTime", "electionId"}
RECENT = 900   # seconds: ids, dates and timestamps this fresh were made by the server during the run

def fresh(seconds): return abs(time.time() - seconds) < RECENT
def text(v, skip=frozenset()):
    """A value as readable text that differs whenever type, value or field order differ."""
    if isinstance(v, bool): return "true" if v else "false"
    if isinstance(v, RawBSONDocument): return text(bson.decode(v.raw), skip)
    if isinstance(v, dict): return "{" + ", ".join(f"{k}: {text(x, skip)}" for k, x in v.items() if k not in skip) + "}"
    if isinstance(v, (list, tuple)): return "[" + ", ".join(text(x, skip) for x in v) + "]"
    if isinstance(v, Code): return f"Code({str(v)!r}" + (f", {text(v.scope, skip)}" if v.scope is not None else "") + ")"
    if isinstance(v, str): return json.dumps(v, ensure_ascii=False)
    if isinstance(v, Int64): return f"{int(v)}L"
    if isinstance(v, int): return str(v)
    if isinstance(v, float): return repr(float(f"{v:.13g}")) if math.isfinite(v) else str(v)
    if v is None: return "null"
    if isinstance(v, ObjectId): return "ObjectId(new)" if fresh(int.from_bytes(v.binary[:4], "big")) else f"ObjectId({v})"
    if isinstance(v, datetime.datetime): return "Date(now)" if fresh((v.replace(tzinfo=None) - EPOCH).total_seconds()) else f"Date({v.replace(tzinfo=None).isoformat()})"
    if isinstance(v, DatetimeMS): return f"Date({int(v)} ms)"
    if isinstance(v, Timestamp): return "Timestamp(now)" if fresh(v.time) else f"Timestamp({v.time}, {v.inc})"
    if isinstance(v, Decimal128): return f"Decimal({v})"
    if isinstance(v, Binary): return f"Binary({v.subtype}, {v.hex()})"
    if isinstance(v, bytes): return f"Binary(0, {v.hex()})"
    if isinstance(v, Regex): return f"Regex({v.pattern!r}, {v.flags})"
    if isinstance(v, (MinKey, MaxKey)): return type(v).__name__
    if isinstance(v, DBRef): return f"DBRef({text(v.as_doc(), skip)})"
    if isinstance(v, (set, frozenset)): return text(sorted(v, key=str), skip)
    return f"{type(v).__name__}({v})"

def walk(v, parts):
    """All values at a path; * stands for any key or position."""
    if not parts: yield v; return
    for x in children(v, parts[0]): yield from walk(v[x], parts[1:])
def children(v, key):
    if isinstance(v, dict): return list(v) if key == "*" else [key] if key in v else []
    if isinstance(v, list): return list(range(len(v))) if key == "*" else [int(key)] if key.isdigit() and int(key) < len(v) else []
    return []
def leave_out(v, parts):
    for x in children(v, parts[0]):
        if len(parts) > 1: leave_out(v[x], parts[1:])
        elif isinstance(v, dict): del v[x]
        else: v[x] = "(ignored)"
def as_sets(v, paths, skip):
    """Sorts the arrays at these paths, the innermost first."""
    for p in sorted(paths, key=lambda p: -p.count(".")):
        for x in walk(v, p.split(".")):
            if isinstance(x, list): x.sort(key=lambda y: text(y, skip))
def find(v, path):
    found = list(walk(v, path.split(".")))
    if not found: raise KeyError(path)
    return found[0]

BATCHES = ("firstBatch", "nextBatch")
def documents(reply):
    """The documents or values that a reply holds, or None."""
    c = reply.get("cursor") if isinstance(reply.get("cursor"), dict) else {}
    return next((c[b] for b in BATCHES if b in c), next((reply[k] for k in ("values", "documents", "results") if k in reply), None))

class Answer:
    """What a server answered to one step: ok with a text to compare, or refused, or lost."""
    def __init__(self, kind, value, reply=None, doc=None):
        self.kind, self.value, self.reply, self.doc = kind, value, reply, doc
        self.refused = kind == "refused" or kind == "ok" and isinstance(reply, dict) and bool(reply.get("writeErrors") or reply.get("writeConcernError"))
        self.told = kind == "ok" and re.match(r'\[?"refused\b', value) is not None   # a case with "call" that caught the error and gave it as its result
    def __eq__(self, o): return (self.kind, self.value) == (o.kind, o.value)
    def __str__(self): return self.value if self.kind == "ok" else f"{self.kind}: {self.value}"

def sorted_fields(v):
    if isinstance(v, dict): return {k: sorted_fields(v[k]) for k in sorted(v)}
    return [sorted_fields(x) for x in v] if isinstance(v, list) else v
def only_order(a, b):
    """Do two answers differ in nothing but the order of fields?"""
    return a.doc is not None and b.doc is not None and text(sorted_fields(a.doc), UNSTABLE | {"errmsg"}) == text(sorted_fields(b.doc), UNSTABLE | {"errmsg"})
def tidy(reply, opts):
    """A reply as an Answer, without what differs between any two servers."""
    skip = UNSTABLE if opts.get("message") else UNSTABLE | {"errmsg"}
    if reply.get("ok") != 1:
        keep = {k: reply[k] for k in ("code", "codeName", "keyPattern", "keyValue", "errInfo", "errorLabels", "writeErrors") if k in reply}
        a = Answer("refused", text(keep, UNSTABLE), reply); a.message = reply.get("errmsg", "")
        if opts.get("message"): a.value += " " + a.message
        return a
    r = copy.deepcopy(reply)
    if isinstance(r.get("cursor"), dict) and r["cursor"].get("id"): r["cursor"]["id"] = "(open)"
    for p in opts.get("ignore", ()): leave_out(r, p.split("."))
    as_sets(r, opts.get("sets", ()), skip)
    if opts.get("unordered") and isinstance(d := documents(r), list): d.sort(key=lambda x: text(x, skip))
    if "only" in opts: r = {p: list(walk(r, p.split("."))) for p in opts["only"]}
    return Answer("ok", text(r, skip), reply, r)

# ---------------------------------------------------------------- running a case on one server

class Side:
    """One server during one case."""
    def __init__(self, process, pair, db, case):
        self.process, self.port, self.auth, self.name, self.case = process, process.port, pair.auth, db, case
        self.ca, self.client_pem = pair.ca, pair.client_pem
        self.wires, self.replies, self.threads, self.clients = {}, {}, {}, []
        self.open = {}   # transactions that the case has used
        self.timeout = case.get("timeout", 60)
    def close(self):
        for t, _ in self.threads.values(): t.join(1)
        for w in self.wires.values(): w.close()
        for c in self.clients: c.close()
    def wire(self, client=None, user=()):
        if client not in self.wires:
            if user == (): user = ADMIN if self.auth else None
            if self.case.get("alone") and self.process.proc.poll() is not None: raise Lost("the server is not running")
            self.wires[client] = Wire(self.port, self.fill(user and list(user)), self.timeout)
        return self.wires[client]
    def fill(self, v):
        """Replaces @db and Refs."""
        if isinstance(v, str) and type(v) is str: return v.replace("@db", self.name)
        if isinstance(v, Ref):
            name, _, path = v.path.partition("."); return find(self.replies[name], path) if path else self.replies[name]
        if type(v) is dict: return {self.fill(k): self.fill(x) for k, x in v.items()}
        if type(v) is list: return [self.fill(x) for x in v]
        return v
    def send(self, cmd, wire=None):
        cmd = self.fill(cmd); cmd = {**cmd, "$db": cmd.get("$db", self.name)}
        if {"autocommit", "lsid", "txnNumber"} <= cmd.keys(): self.open[repr((cmd["lsid"], cmd["txnNumber"]))] = {k: cmd[k] for k in ("lsid", "txnNumber", "autocommit")}
        return (wire or self.wire()).run(cmd)
    def must(self, cmd):
        r = self.send(cmd)
        if r.get("ok") != 1 or r.get("writeErrors"): raise Setup(f"{next(iter(cmd))}: {r.get('code', '')} {r.get('errmsg') or r.get('writeErrors')}")
        return r
    def setup(self):
        self.forget_users(self.name)
        for name, c in self.case.get("setup", {}).items():
            c = {"docs": c} if isinstance(c, list) else c
            self.must({"create": name, **c.get("options", {})})
            docs = c.get("docs", [])
            for i in range(0, len(docs), 5000): self.must({"insert": name, "documents": docs[i:i + 5000]})
            if c.get("indexes"): self.must({"createIndexes": name, "indexes": c["indexes"]})
    def step(self, step, opts):
        """Runs one step and gives its Answer, or None for a step without one."""
        if "sleep" in step: time.sleep(step["sleep"]); return None
        if "restart" in step: self.process.restart(step["restart"]); [w.close() for w in self.wires.values()]; self.wires = {}; return None
        if "join" in step:
            t, box = self.threads.pop(step["join"]); t.join(self.timeout); self.replies[step["join"]] = box[0].reply if box else None
            return box[0] if box else Answer("lost", f"no answer in {self.timeout} seconds")
        cmd = step.get("run", step)
        try: wire = self.wire(step.get("client"), step.get("user", ()))
        except Refused as e: return tidy(e.reply, opts)
        except Lost as e: return Answer("lost", str(e))
        if step.get("background"):
            box = []; t = threading.Thread(target=lambda: box.append(self.answer(cmd, step, wire, opts)), daemon=True)
            self.threads[step["as"]] = t, box; t.start(); return None
        a = self.answer(cmd, step, wire, opts)
        if "as" in step: self.replies[step["as"]] = a.reply
        return a
    def answer(self, cmd, step, wire, opts):
        try:
            r = self.send(cmd, wire)
            if step.get("all") and r.get("ok") == 1: r = self.drain(r, cmd, wire)
            end = time.time() + step.get("timeout", 75)
            while "until" in step and r.get("code") != 59 and time.time() < end and any(x not in walk(r, p.split(".")) for p, x in step["until"].items()): time.sleep(.1); r = self.send(cmd, wire)
            return tidy(r, opts)
        except (KeyError, TypeError) as e: return Answer("refused", f"an earlier reply has no {e}")
        except (Lost, bson.errors.InvalidBSON) as e:
            self.wires = {k: w for k, w in self.wires.items() if w is not wire}; wire.close()
            if self.case.get("alone"): time.sleep(.2)   # if it is about to end, let it
            return Answer("lost", str(e))
    def drain(self, r, cmd, wire):
        c = r["cursor"]; docs = c["firstBatch"]; more = {k: cmd[k] for k in ("lsid", "txnNumber", "autocommit", "$db") if k in cmd}
        while c["id"]:
            n = self.send({"getMore": Int64(c["id"]), "collection": c["ns"].split(".", 1)[1], **more}, wire)
            if n.get("ok") != 1: return n
            c = n["cursor"]; docs += c["nextBatch"]
        return {"documents": docs, "ok": 1.0}
    def state(self):
        """Everything stored in the case's database."""
        out = []
        for c in self.must({"listCollections": 1, "cursor": {"batchSize": 10000}})["cursor"]["firstBatch"]:
            name = c["name"]
            if name.startswith("system."): continue
            docs = self.drain(self.must({"find": name, "batchSize": 5000}), {}, self.wire())["documents"]
            ix = [] if c["type"] == "view" else self.must({"listIndexes": name, "cursor": {}})["cursor"]["firstBatch"]
            out.append(f"{name} ({c['type']}) {text(c['options'])}\n  indexes: {sorted(map(text, ix))}\n  documents: {sorted(map(text, docs))}")
        return Answer("ok", "\n".join(sorted(out)))
    def drop(self):
        for t in list(self.open.values()): self.send({"abortTransaction": 1, **t, "$db": "admin"})   # one left open would hold up the drop; for one that has ended this is refused
        names = [self.name]
        if "@db_" in repr(self.case): names = [d["name"] for d in self.send({"listDatabases": 1, "nameOnly": True, "$db": "admin"}).get("databases", []) if d["name"].startswith(self.name)]
        for n in names:
            self.send({"dropDatabase": 1, "$db": n}); self.forget_users(n)
    def forget_users(self, db):
        """Users and roles outlive their database."""
        if self.auth or re.search("createUser|createRole", repr(self.case)):
            for c in ("dropAllUsersFromDatabase", "dropAllRolesFromDatabase"): self.send({c: 1, "$db": db})
    # what a case with "call" may use
    @property
    def db(self):
        if not self.clients: self.client()
        return self.clients[0][self.name]
    def client(self, **opts):
        user = dict(username=ADMIN[0], password=ADMIN[1], authSource=ADMIN[2]) if self.auth and "username" not in opts and "authMechanism" not in opts else {}
        if opts.get("username", "") is None: del opts["username"]
        c = pymongo.MongoClient("127.0.0.1", self.port, **{"directConnection": True, "serverSelectionTimeoutMS": 5000, "socketTimeoutMS": self.timeout * 1000, **user, **opts})
        self.clients.append(c); return c
    def run(self, cmd): return self.send(cmd)
    def tool(self, name, *args, inp=None): return tool(name, *args, inp=inp)

class Setup(Exception):
    """The collections of a case can't be made."""

def tool(name, *args, inp=None):
    """Runs one of MongoDB's own tools and gives what it prints."""
    r = subprocess.run([*mongodb.program(name), *args], input=inp, capture_output=True, timeout=100, env={**os.environ, "HOME": mongodb.shell_home()})
    if r.returncode: raise ToolFailed((r.stderr or r.stdout).decode(errors="replace")[-300:])
    return r.stdout
class ToolFailed(Exception): pass

def called(side, f):
    """The Answer of a case that is a function."""
    try: return Answer("ok", text(v := f(side), UNSTABLE), v)
    except NetworkTimeout: return Answer("lost", "no answer in time")
    except AutoReconnect as e: return Answer("lost", str(e)[:200])
    except PyMongoError as e: a = Answer("refused", str(code_of(e))); a.message = str(e).split(", full error")[0]; return a
    except Lost as e: return Answer("lost", str(e))
    except Exception as e:   # an answer without its fields, a tool that fails, or a mistake in the function
        a = Answer("refused", f"{type(e).__name__}: {e}"[:300]); a.broken = not isinstance(e, (ToolFailed, OSError)); return a
def code_of(e):
    d = getattr(e, "details", None) or {}
    return getattr(e, "code", None) or (d.get("writeErrors") or [{}])[0].get("code") or type(e).__name__

# ---------------------------------------------------------------- comparing the two servers

def label(step):
    cmd = step.get("run", step); return re.sub(r"\s+", " ", repr(cmd))[:300]
OPTIONS = "ignore", "only", "unordered", "sets", "message"
def options(case, step):
    return {**{k: case[k] for k in OPTIONS if k in case}, **{k: step[k] for k in OPTIONS if k in step}}
def may_fail(case, step): return step.get("fails", case.get("fails", "maybe" if case.get("random") else False))

READS = {"find", "aggregate", "count", "distinct", "getMore", "explain", "listIndexes", "listCollections", "listDatabases"}
def changes_something(step):
    """Does a step do more than read? The first read of a transaction does: it begins it."""
    cmd = step.get("run", step); return "autocommit" in cmd or next(iter(cmd), None) not in READS
def run_side(process, pair, db, case):
    """The answers of one server: to the setup, to each step, and what is stored at the end."""
    if case.get("alone") and process.proc.poll() is not None and not process.revive(): process.start(); process.tune()   # an earlier case has shut it down
    side = Side(process, pair, db, case); answers = [Answer("ok", "(made)")]
    try:
        try: side.setup()
        except (Setup, Lost) as e: return [Answer("lost" if isinstance(e, Lost) else "refused", str(e))]
        if "call" in case: return [called(side, case["call"])]
        for s in case["steps"]: answers.append(side.step(s, options(case, s)))
        if case.get("state", True):
            try: answers.append(side.state())
            except (Setup, Lost, KeyError) as e: answers.append(Answer("lost", f"stored data: {e}"))
        return answers
    finally:
        try:
            if case.get("lane") is None: side.drop()
        except (Lost, Refused): pass
        side.close()

def run_case(case, pair, db):
    """Runs a case on both servers. Gives {status, diffs, mistakes, answered}."""
    ours, real = run_side(pair.ours, pair, db, case), run_side(pair.real, pair, db, case)
    steps = [("result" if "call" in case else "setup", {})] + [(label(s), s) for s in case.get("steps", ())] + [("stored data afterwards", {"fails": False})]
    if case.get("compare"): ours[0].value, real[0].value = (text(v, UNSTABLE) for v in case["compare"](ours[0].reply, real[0].reply)) if ours[0].kind == real[0].kind == "ok" else (ours[0].value, real[0].value)
    if case.get("loose_ints"):
        for a in (*ours, *real):
            if a: a.value = re.sub(r"(\d)L\b", r"\1", a.value)
    refused = any(b and (b.refused or b.told) for b in real)
    seen = [(name, step, b) for (name, step), b in zip(steps, real) if b]
    mistakes = [f"MongoDB: {b} {getattr(b, 'message', '')} at {name}" for name, step, b in seen if b.kind == "lost" and may_fail(case, step) != "lost" or b.refused and not may_fail(case, step)]
    mistakes += [f"marked as fails, but MongoDB does it: {name}" for name, step, b in seen if step.get("fails") is True and b.kind == "ok" and not b.refused]
    if getattr(real[0], "broken", False): mistakes = [f"the function itself fails on MongoDB: {real[0].value}"]   # it would on both, and seem to pass
    diffs, missing = [], False
    for (name, step), a, b in zip(steps, ours, real):
        if not b or a == b or case.get("any_fields") and only_order(a, b): continue
        diffs.append({"step": name, "ours": shown(a), "mongodb": shown(b), "silent": a.kind == "ok" and not a.told and not missing, "lost": a.kind == "lost", "order": only_order(a, b)})
        missing |= a.kind != "ok" and b.kind == "ok" and changes_something(step)   # what differs after this is only its consequence
    if case.get("fails") is True and not refused: mistakes.append("marked as fails, but MongoDB refuses nothing")
    diffs += disagreements(case, ours)
    return {"status": "fail" if diffs else "pass", "diffs": diffs, "mistakes": mistakes, "refused": refused, "answered": all(a is None or a.kind == "ok" and not a.told for a in ours)}
def shown(a): return (str(a) + (f" ({a.message})" if getattr(a, "message", "") else ""))[:20000]
def disagreements(case, ours):
    """Steps marked as the same, whose documents differ on our server."""
    groups = {}; out = []
    for s, a in zip(case.get("steps", ()), ours[1:]):
        if "same" in s and a and a.kind == "ok": groups.setdefault(s["same"], []).append((label(s), sorted(map(text, documents(a.reply) or [a.reply.get("n")]))))
    for g in groups.values(): out += [{"step": f"{n} (should equal {g[0][0]})", "ours": str(d)[:20000], "mongodb": f"ours before: {g[0][1]}"[:20000], "silent": True, "lost": False} for n, d in g[1:] if d != g[0][1]]
    return out
