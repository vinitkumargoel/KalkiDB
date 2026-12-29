#!/usr/bin/env python3
"""Runs the commands of DocumentDB's PostgreSQL tests on our server and on MongoDB 9.0.9, and compares every answer. The
first run makes the commands, which takes PostgreSQL and some ten minutes. README.md says how."""
import argparse, collections, glob, hashlib, json, multiprocessing, os, queue, re, subprocess, sys, tempfile, threading, time
HERE = os.path.dirname(os.path.abspath(__file__)); sys.path[:0] = [f"{HERE}/../harness"]; sys.dont_write_bytecode = True
import bson
from bson import json_util
from bson.codec_options import DatetimeConversion
from bson.json_util import JSONOptions
import lib, suites
from servers import Lab
from common.wire import Lost, Wire

READ = JSONOptions(datetime_conversion=DatetimeConversion.DATETIME_AUTO, tz_aware=False)
# what of a statistic every server should agree on
ONLY = {"collStats": ["ns", "count", "size", "nindexes", "capped"], "dbStats": ["db", "collections", "views", "objects", "indexes"], "validate": ["ns", "nrecords", "nIndexes", "valid"], "compact": ["ok"], "listDatabases": ["databases.*.name"]}
LEFT_OUT = {"listCollections": ["cursor.firstBatch.*.info.uuid"], "usersInfo": ["users.*.userId"]}
SETS = {"usersInfo": ["users", "users.*.roles"], "rolesInfo": ["roles", "roles.*.roles", "roles.*.inheritedRoles", "roles.*.privileges"], "listCollections": ["cursor.firstBatch"], "connectionStatus": ["authInfo.authenticatedUserRoles"]}
# these differ by nature: names of machines, and what is made anew each time
NOISE = ["uuid", "cursor.firstBatch.*.host", "cursor.firstBatch.*.userId", "cursor.firstBatch.*.credentials", "cursor.firstBatch.*.localTime"]
KEPT = ("admin", "local", "config")

def made():
    """The directory with the commands. They stay out of this repository: some of the tests they come from were first MongoDB's."""
    source = suites.source("sql"); out = f"{source}/.commands"
    if not os.path.exists(out):
        print("Making the commands from DocumentDB's tests...", file=sys.stderr, flush=True)
        with tempfile.TemporaryDirectory() as calls:
            for c in ([f"{HERE}/record.py", source, calls], [f"{HERE}/convert.py", calls, out + ".new"]): subprocess.run([sys.executable, *c], check=True, stdout=subprocess.DEVNULL)
        os.rename(out + ".new", out)
    return out
def tests(pattern=""):
    """{name: lines} of every file whose name matches."""
    return {n: open(f).read().splitlines() for f in sorted(glob.glob(f"{made()}/*.txt")) if re.search(pattern, n := os.path.basename(f)[:-4])}

class Side:
    """One of the two servers."""
    def __init__(self, process): self.process, self.wire = process, None; self.saved = None
    def run(self, db, cmd):
        try:
            self.wire = self.wire or Wire(self.process.port, None, 60); r = self.wire.run({**cmd, "$db": db})
            c = r.get("cursor")
            if r.get("ok") == 1 and isinstance(c, dict) and c.get("id") and "firstBatch" in c and not cmd.get("tailable"):
                docs = c["firstBatch"]
                while c["id"]:
                    n = self.wire.run({"getMore": bson.Int64(c["id"]), "collection": c["ns"].split(".", 1)[1], "$db": db})
                    if n.get("ok") != 1: return n
                    c = n["cursor"]; docs += c["nextBatch"]
                r["cursor"] = {**r["cursor"], "id": bson.Int64(0)}
            return r
        except (Lost, bson.errors.InvalidBSON) as e:
            if self.wire: self.wire.close()
            self.wire = None; self.process.revive(); return {"lost": str(e)}
    def clean(self):
        for d in self.run("admin", {"listDatabases": 1, "nameOnly": True}).get("databases", ()):
            if d["name"] not in KEPT: self.run(d["name"], {"dropDatabase": 1})
        # when each server removes what has expired is up to its clock
        self.run("admin", {"setParameter": 1, "ttlMonitorEnabled": False})
        for d in ("admin",): self.run(d, {"dropAllUsersFromDatabase": 1}); self.run(d, {"dropAllRolesFromDatabase": 1})
    def save(self, names):
        """Remembers what these collections hold, as a transaction may be undone. Real ones can't make collections and indexes as PostgreSQL's can."""
        self.saved = {(d, c): r["cursor"]["firstBatch"] for d, c in names if (r := self.run(d, {"find": c})).get("ok") == 1}
    def restore(self):
        for (d, c), docs in (self.saved or {}).items():
            self.run(d, {"delete": c, "deletes": [{"q": {}, "limit": 0}]})
            for i in range(0, len(docs), 1000): self.run(d, {"insert": c, "documents": docs[i:i + 1000], "bypassDocumentValidation": True})
        self.saved = None

def answer(name, r):
    if "lost" in r: return lib.Answer("lost", r["lost"])
    opts = {"ignore": [*LEFT_OUT.get(name, ()), *NOISE], "sets": SETS.get(name, ())}
    if name in ONLY and r.get("ok") == 1: opts["only"] = ONLY[name]
    return lib.tidy(r, opts)
def sort(v):
    """The value with every array in one order."""
    if isinstance(v, dict): return {k: sort(x) for k, x in v.items()}
    return sorted((sort(x) for x in v), key=repr) if isinstance(v, list) else v
def reordered(a, b, text):
    """The same in another order, where MongoDB promises none? Arrays inside documents count when a stage or operator makes them so."""
    if not (a.kind == b.kind == "ok" and isinstance(a.doc, dict) and isinstance(b.doc, dict)): return False
    if lib.tidy(a.reply, {"unordered": True}) == lib.tidy(b.reply, {"unordered": True}): return True
    return bool(re.search(r"\$(addToSet|setUnion|graphLookup|facet|lookup|indexStats)\b|usersInfo|system\.roles", text)) and repr(sort(a.doc)) == repr(sort(b.doc))
def chance(a, b, text):
    """Is the answer up to chance?"""
    return a.kind == b.kind == "ok" and bool(re.search(r"\$(sample|sampleRate|rand)\b", text))
def key(name, text): return f"{name} {hashlib.sha1(text.encode()).hexdigest()[:10]}"

def both(sides, f):
    out = [None, None]
    def one(i): out[i] = f(sides[i])
    t = threading.Thread(target=one, args=(0,)); t.start(); one(1); t.join(); return out
WRITES = {"insert", "update", "delete", "findAndModify", "findandmodify"}
def run_file(name, lines, sides):
    """Gives [status, line number, command, ours, MongoDB's] of each command."""
    both(sides, Side.clean); out, known, upserted = [], set(), set()
    for n, line in enumerate(lines, 1):
        if not line.startswith('"'): continue
        if "\t" not in line:
            word = json.loads(line)
            if word == "begin" and not sides[0].saved:
                rest = lines[n:]; end = next((x for x in rest if "\t" not in x), "")
                if end == '"rollback"': both(sides, lambda s: s.save(sorted(known)))
            elif word == "rollback": both(sides, Side.restore)
            else: sides[0].saved = sides[1].saved = None
            continue
        db, text = line.split("\t", 1); db = json.loads(db); cmd = json_util.loads(text, json_options=READ); kind = next(iter(cmd), "")
        if isinstance(cmd.get(kind), str) and kind in WRITES | {"create"}: known.add((db, cmd[kind]))
        if '"upsert"' in text: upserted.add((db, str(cmd[kind])))
        # MongoDB 9.0.9 stops for good at this: "Found an invalid index", as a wildcard index can't expire
        if kind == "collMod" and "expireAfterSeconds" in text and "wildcard" in text: continue
        a, b = both(sides, lambda s: answer(kind, s.run(db, cmd)))
        status = "same" if a == b else "lost" if a.kind == "lost" else "order" if reordered(a, b, text) else "chance" if chance(a, b, text) else ("upsert" if (db, str(cmd[kind])) in upserted else "fields") if lib.only_order(a, b) else "code" if a.kind == b.kind == "refused" else "refused" if a.kind == "refused" else "accepted" if b.kind == "refused" else "wrong"
        out.append((status, name, n, db, text, "" if a == b else lib.shown(a)[:6000], "" if a == b else lib.shown(b)[:6000]))
    both(sides, Side.clean); return out

LAB = SIDES = None
def start(binary):
    global LAB, SIDES
    LAB = Lab(binary); pair = LAB.pair("single"); SIDES = Side(pair.ours), Side(pair.real)
def work(job):
    try: return run_file(*job, SIDES)
    except Exception as e: return [("broken", job[0], 0, "", repr(e), "", "")]

def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--binary", default=f"{HERE}/../../target/release/kalkidb"); p.add_argument("--file", default="", help="only files whose name matches this")
    p.add_argument("--jobs", type=int, default=2); p.add_argument("--json", help="write every difference to this file"); p.add_argument("--verbose", action="store_true", help="show every difference")
    p.add_argument("--remember", action="store_true", help="write what differs to known.txt")
    a = p.parse_args(); files = tests(a.file); count, seen = collections.Counter(), []; begun = time.time()
    # each process has servers of its own, as the tests use fixed names for databases
    jobs = sorted(files.items(), key=lambda x: -len(x[1])); procs = []
    todo, done = multiprocessing.Queue(), multiprocessing.Queue()
    for j in jobs: todo.put(j)
    def serve():
        start(a.binary)
        try:
            while True:
                try: j = todo.get(timeout=.5)
                except Exception: break
                done.put(work(j))
            done.put([(None, "", 0, "", "", "\n".join(c for p in LAB.procs if p.name.startswith("ours") for c in p.crashes), "")])
        finally: LAB.close()
    for _ in range(min(a.jobs, len(jobs))): x = multiprocessing.get_context("fork").Process(target=serve); x.start(); procs.append(x)
    left, crashes = len(jobs) + len(procs), []
    while left:
        try: got = done.get(timeout=5)
        except queue.Empty:
            if any(x.exitcode for x in procs): sys.exit("a worker died, so the run is not complete (out of memory?)")
            continue
        for r in got:
            if r[0] is None: crashes += [r[5]] if r[5] else []
            else: count[r[0]] += 1; seen += [r] if r[0] != "same" else []
        left -= 1
    for x in procs: x.join()
    # the fields that an upsert takes from its query come in an order that differs from run to run of MongoDB
    fine = ("order", "chance", "upsert"); keys = {key(r[1], r[4]) for r in seen if r[0] not in fine}
    incomplete = crashes or count["broken"]
    if a.remember and incomplete: print(f"known.txt was not written: {len(crashes)} servers crashed and {count['broken']} files broke the test")
    if a.remember and not a.file and not incomplete: suites.remember("sql", "ours", keys)
    known = suites.known("sql", "ours"); new = [r for r in seen if r[0] not in fine and key(r[1], r[4]) not in known]
    if a.json: open(a.json, "w").writelines(json.dumps(r) + "\n" for r in seen)
    for s, f, n, db, cmd, ours, real in seen if a.verbose else new: print(f"--- {s}: {f}:{n} [{db}] {cmd[:1500]}\n  ours:    {ours[:1500]}\n  MongoDB: {real[:1500]}")
    names = {"same": "same answer", "lost": "no answer from ours", "wrong": "another answer", "accepted": "ours does what MongoDB refuses", "refused": "ours refuses what MongoDB does", "code": "another error", "fields": "another order of fields", "order": "another order where none is promised", "chance": "random by nature", "upsert": "another order of the fields of an upsert", "broken": "the test itself failed"}
    print(f"{sum(count.values())} commands of {len(files)} files in {time.time() - begun:.0f} s"); print("\n".join(f"{count[k]:7} {v}" for k, v in names.items() if count[k]))
    for c in crashes: print("OUR SERVER CRASHED:", c)
    print(f"{len(keys & known)} differences are in known.txt, {len(new)} are new"); sys.exit(bool(crashes or new or a.remember and incomplete))
if __name__ == "__main__": main()
