#!/usr/bin/env python3
"""The operations of the command line, such as kalkidb find: each one against a server, what they print, the numbers they end with, --readOnly, limits,
transactions, changes, and signing in.
usage: cli.py <server binary>     needs nothing else"""
import atexit, json, os, shutil, socket, subprocess, sys, tempfile, threading, time

exe, d, procs, bad = os.path.abspath(sys.argv[1]), tempfile.mkdtemp(prefix="cli-"), [], 0
def end():
    for p in procs: p.kill(); p.wait()
    shutil.rmtree(d, ignore_errors=True)
atexit.register(end)
CLEAN = {k: v for k, v in os.environ.items() if not k.startswith("KALKIDB_")}
def serve(*a, **env):
    s = socket.socket(); s.bind(("127.0.0.1", 0)); port = s.getsockname()[1]; s.close()
    procs.append(subprocess.Popen([exe, "--dbpath", f"{d}/{port}", "--port", str(port), "--dashboard", "off", *a], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, env=CLEAN | env))
    for _ in range(200):
        try: socket.create_connection(("127.0.0.1", port)).close(); return port
        except OSError: time.sleep(0.05)
    sys.exit("the server did not start")
def run(port, *a, stdin=None, **env):
    """The number it ends with, its answer and its error."""
    a = [x if isinstance(x, str) else json.dumps(x) for x in a]
    p = subprocess.run([exe, *a], input=stdin, capture_output=True, text=True, timeout=120, env=CLEAN | {"KALKIDB_URI": f"mongodb://127.0.0.1:{port}"} | env)
    read = lambda s: [json.loads(l) for l in s.splitlines()] if "--lines" in a else json.loads(s) if s.strip() else None
    return p.returncode, read(p.stdout), json.loads(p.stderr) if p.stderr.strip() else None
def check(what, want, got):
    global bad
    if got != want: bad += 1
    print("ok  " if got == want else "BAD ", what, "" if got == want else f"\n     wanted {want}\n     got    {got}")
def refused(r): return r[0], r[2] and r[2]["ok"], r[2] and r[2]["error"]["name"]

port = serve("--replSet", "rs0")
kalki = lambda *a, **k: run(port, *a, **k)
def ok(*a, **k):
    c, o, e = kalki(*a, **k)
    if c or e: check(f"{a} runs", (0, None), (c, e)); sys.exit("cannot go on")
    return o

check("starting a replica set", 1, ok("run", "admin", {"replSetInitiate": {"_id": "rs0", "members": [{"_id": 0, "host": f"127.0.0.1:{port}"}]}})["ok"])
for _ in range(100):
    s = ok("status")
    if s["isWritablePrimary"]: break
    time.sleep(0.1)
check("status", ("rs0", True, True), (s["setName"], s["isWritablePrimary"], s["transactions"]))

# adding
r = ok("insert", "shop.orders", {"item": "tea", "total": 5.0, "at": {"$date": "2026-12-29T10:00:00Z"}})
check("insert: one", (1, 1, ["$oid"]), (r["ok"], r["inserted"], list(r["insertedIds"][0])))
tea = r["insertedIds"][0]
check("insert: an array", {"ok": 1, "inserted": 2, "insertedIds": [1, 2]}, ok("insert", "shop.orders", [{"_id": 1, "item": "milk"}, {"_id": 2, "item": "milk", "n": {"$numberLong": "9007199254740993"}}]))
many = "\n".join(json.dumps({"_id": i, "n": i, "s": "x" * 50}) for i in range(2500))
r = ok("insert", "shop.many", "-", stdin=many)
check("insert: lines from the standard input, in parts", (2500, False), (r["inserted"], "insertedIds" in r))
open(f"{d}/docs.json", "w").write(json.dumps([{"_id": "f"}]))
check("insert: a file", 1, ok("insert", "shop.files", f"@{d}/docs.json")["inserted"])
c, o, e = kalki("insert", "shop.orders", [{"_id": 3}, {"_id": 1}, {"_id": 4}])
check("insert: a duplicate", (1, 0, 1, [3], 1, "DuplicateKey", 11000), (c, o["ok"], o["inserted"], o["insertedIds"], o["writeErrors"][0]["index"], e["error"]["name"], e["error"]["code"]))
c, o, e = kalki("insert", "shop.orders", [{"_id": 1}, {"_id": 4}, {"_id": 2}, {"_id": 5}], "--unordered")
check("insert: duplicates, going on", (1, 2, [4, 5], [0, 2]), (c, o["inserted"], o["insertedIds"], [x["index"] for x in o["writeErrors"]]))

# reading
check("find: types stay", [{"_id": tea, "item": "tea", "total": 5.0, "at": {"$date": "2026-12-29T10:00:00.000Z"}}], ok("find", "shop.orders", {"item": "tea"})["documents"])
check("find: by its id", 1, ok("find", "shop.orders", {"_id": tea})["count"])
check("find: large numbers stay exact", {"$numberLong": "9007199254740993"}, ok("find", "shop.orders", {"_id": 2})["documents"][0]["n"])
check("find: options", {"ok": 1, "documents": [{"n": 2497}, {"n": 2496}], "count": 2, "more": True},
      ok("find", "shop.many", {}, "--sort", {"n": -1}, "--skip", "2", "--limit=2", "--projection", {"n": 1, "_id": 0}))
r = ok("find", "shop.many"); check("find: 100 unless asked", (100, True), (r["count"], r["more"]))
r = ok("find", "shop.many", "--limit", "0"); check("find: all", (2500, False), (r["count"], r["more"]))
r = ok("find", "shop.many", "--limit", "2500"); check("find: exactly all", (2500, False), (r["count"], r["more"]))
r = ok("find", "shop.many", "--limit", "0", "--maxBytes", "1000"); check("find: few bytes", (True, True), (0 < r["count"] < 20, r["more"]))
c, o, e = kalki("find", "shop.many", "--lines", "--limit", "3"); check("find: lines", (0, [0, 1, 2], True), (c, [x["_id"] for x in o], e["more"]))
check("find: nothing there", {"ok": 1, "documents": [], "count": 0, "more": False}, ok("find", "shop.none"))
check("find: --db", 1, ok("find", "orders", {"item": "tea"}, "--db", "shop")["count"])
check("count", {"ok": 1, "count": 1250}, ok("count", "shop.many", {"n": {"$gte": 1250}}))
check("distinct", ["milk", "tea"], sorted(ok("distinct", "shop.orders", "item")["values"]))
check("aggregate", [{"_id": "milk", "n": 2}], ok("aggregate", "shop.orders", [{"$match": {"item": "milk"}}, {"$group": {"_id": "$item", "n": {"$sum": 1}}}])["documents"])
r = ok("aggregate", "shop.many", [{"$match": {}}], "--limit", "10"); check("aggregate: limited", (10, True), (r["count"], r["more"]))
r = ok("aggregate", "shop.many", [{"$match": {}}], "--limit", "0"); check("aggregate: all", (2500, False), (r["count"], r["more"]))

# changing
check("update: one", {"ok": 1, "matched": 1, "modified": 1}, ok("update", "shop.orders", {"item": "milk"}, {"$set": {"paid": True}}))
check("update: many", {"ok": 1, "matched": 2, "modified": 1}, ok("update", "shop.orders", {"item": "milk"}, {"$set": {"paid": True}}, "--many"))
check("update: upsert", {"ok": 1, "matched": 0, "modified": 0, "upsertedId": 77}, ok("update", "shop.orders", {"_id": 77}, {"$set": {"a": 1}}, "--upsert"))
check("update: a pipeline", 1, ok("update", "shop.orders", {"_id": 77}, [{"$set": {"b": "$a"}}])["modified"])
check("update: without an operator", (2, 0, "Usage"), refused(kalki("update", "shop.orders", {"_id": 77}, {"a": 1})))
check("replace", [{"_id": 77, "c": 1}], (ok("replace", "shop.orders", {"_id": 77}, {"c": 1}), ok("find", "shop.orders", {"_id": 77})["documents"])[1])
check("delete: one", {"ok": 1, "deleted": 1}, ok("delete", "shop.orders", {"item": "milk"}))
check("delete: many", {"ok": 1, "deleted": 2500}, ok("delete", "shop.many", {}, "--many"))
check("delete: a filter is needed", (2, 0, "Usage"), refused(kalki("delete", "shop.orders")))

# collections and indexes
check("create-index", {"ok": 1, "name": "email_1", "created": True}, ok("create-index", "shop.users", {"email": 1}, {"unique": True}))
check("create-index: again", False, ok("create-index", "shop.users", {"email": 1}, {"unique": True})["created"])
check("indexes", ["_id_", "email_1"], [x["name"] for x in ok("indexes", "shop.users")["indexes"]])
ok("insert", "shop.users", {"email": "a@example.com", "address": {"city": "Pune"}, "tags": [{"k": 1}, {"k": "x"}]})
c, o, e = kalki("insert", "shop.users", {"email": "a@example.com"}); check("a unique index holds", (1, {"email": "a@example.com"}), (c, e["error"].get("keyValue")))
r = ok("describe", "shop.users")
f = {x["path"]: x["types"] for x in r["fields"]}
check("describe", (1, 2, {"string": 1}, {"int": 1, "string": 1}), (r["documents"], len(r["indexes"]), f["address.city"], f["tags.k"]))
check("describe: not there", (1, 0, "NamespaceNotFound"), refused(kalki("describe", "shop.nothing")))
r = ok("explain", "shop.users", {"email": "a@example.com"}); check("explain: a filter", True, "IXSCAN" in json.dumps(r) and "executionStats" in r)
check("explain: a pipeline", 1, ok("explain", "shop.users", [{"$match": {"email": "b"}}])["ok"])
check("drop-index", 1, ok("drop-index", "shop.users", "email_1")["ok"])
check("create: a view", 1, ok("create", "shop.pune", {"viewOn": "users", "pipeline": [{"$match": {"address.city": "Pune"}}]})["ok"])
check("find in a view", 1, ok("find", "shop.pune")["count"])
check("describe a view", "view", ok("describe", "shop.pune")["type"])
check("rename", 1, ok("rename", "shop.files", "shop.papers")["ok"])
r = {x["name"]: x for x in ok("collections", "shop")["collections"]}
check("collections", (1, "view", False), (r["papers"]["documents"], r["pune"]["type"], "files" in r))
check("databases", True, "shop" in [x["name"] for x in ok("databases")["databases"]])
check("drop", 1, ok("drop", "shop.papers")["ok"])
check("drop: not there", (1, 0, "NamespaceNotFound"), refused(kalki("drop", "shop.papers")))

# any command, and several
check("run", 1, ok("run", "shop", {"dbStats": 1})["ok"])
check("run: $db", "shop", ok("run", {"dbStats": 1, "$db": "shop"})["db"])
check("run: unknown", (1, 0, "CommandNotFound"), refused(kalki("run", "shop", {"nonsense": 1})))
c, o, e = kalki("run", "shop", {"insert": "orders", "documents": [{"_id": 1}, {"_id": 1}]}); check("run: errors of single statements", (1, "DuplicateKey"), (c, e["error"]["name"]))
two = [{"insert": "t", "documents": [{"_id": 1}]}, {"insert": "t", "documents": [{"_id": 2}]}]
r = ok("batch", two, "--db", "shop", "--transaction"); check("batch: a transaction", (True, 2, 2), (r["committed"], len(r["results"]), ok("count", "shop.t")["count"]))
c, o, e = kalki("batch", [{"insert": "t", "documents": [{"_id": 3}]}, {"insert": "t", "documents": [{"_id": 1}]}], "--db", "shop", "--transaction")
check("batch: undone together", (1, False, 1, 2), (c, o["committed"], o["stoppedAt"], ok("count", "shop.t")["count"]))
c, o, e = kalki("batch", [{"nonsense": 1}, {"ping": 1}], "--db", "shop"); check("batch: stops at an error", (1, 1), (c, len(o["results"])))
c, o, e = kalki("batch", [{"nonsense": 1}, {"ping": 1}], "--db", "shop", "--unordered"); check("batch: going on", (1, 2), (c, len(o["results"])))

# changes
threading.Timer(1.0, lambda: ok("insert", "shop.t", [{"_id": 10}, {"_id": 11}])).start()
r = ok("watch", "shop.t", "--seconds", "20", "--limit", "1"); check("watch", ["insert", 10], [r["documents"][0]["operationType"], r["documents"][0]["documentKey"]["_id"]])
r = ok("watch", "shop.t", "--seconds", "2", "--after", r["resumeToken"]); check("watch: going on after it", [11], [x["documentKey"]["_id"] for x in r["documents"]])
t = time.time(); r = ok("watch", "shop.t", "--seconds", "1"); check("watch: nothing happens", (0, True, True), (r["count"], "resumeToken" in r, time.time() - t < 10))
r = ok("watch", "shop.t", "--seconds", "1", "--after", r["resumeToken"]); check("watch: a token without a change", 0, r["count"])

# read-only
for a in (["insert", "shop.t", {}], ["drop", "shop.t"], ["run", "shop", {"dropDatabase": 1}], ["aggregate", "shop.t", [{"$out": "u"}]], ["aggregate", "shop.t", [{"$merge": "u"}]],
          ["batch", [{"ping": 1}, {"drop": "t"}], "--db", "shop"]):
    check(f"read-only: {a[0]} {a[2:]}", (5, 0, "ReadOnly"), refused(kalki(*a, "--readOnly")))
check("read-only: from the environment", 5, kalki("delete", "shop.t", {}, KALKIDB_READ_ONLY="1")[0])
check("read-only: nothing happened", (4, 0), (ok("count", "shop.t", "--readOnly")["count"], ok("count", "shop.u")["count"]))
for a in (["status"], ["databases"], ["collections", "shop"], ["describe", "shop.users"], ["indexes", "shop.users"], ["find", "shop.t"], ["explain", "shop.t", {}], ["distinct", "shop.t", "_id"],
          ["aggregate", "shop.t", [{"$match": {}}]], ["run", "shop", {"dbStats": 1}], ["watch", "shop.t", "--seconds", "1"]):
    check(f"read-only: {a[0]} reads", 0, kalki(*a, "--readOnly")[0])

# wrong command lines, and servers that can't be reached
for what, a in {"JSON without quotes": ["find", "shop.t", "{a: 1}"], "an array for a filter": ["find", "shop.t", []], "no database": ["find", "orders"], "an unknown option": ["find", "shop.t", "--colour"],
                "an option of another operation": ["find", "shop.t", "--many"], "a word too many": ["find", "shop.t", {}, {}], "a number": ["find", "shop.t", "--limit", "few"], "twice": ["find", "shop.t", "--limit", "1", "--limit", "2"]}.items():
    check(f"wrong: {what}", (2, 0, "Usage"), refused(kalki(*a)))
check("a filter the server refuses", (1, 0, "BadValue"), refused(kalki("find", "shop.t", {"a": {"$nonsense": 1}})))
check("no server", (3, 0), refused(run(1, "status"))[:2])
check("too slow", (1, "MaxTimeMSExpired"), (lambda r: (r[0], r[2]["error"]["name"]))(kalki("aggregate", "shop.t", [{"$match": {"$expr": {"$function": {"body": "function() { sleep(3000); return true }", "args": [], "lang": "js"}}}}], "--timeout", "1")))
for v in ("find", "help"):
    p = subprocess.run([exe, v, "--help"], capture_output=True, text=True); check(f"{v} --help", (0, True), (p.returncode, "kalkidb find" in p.stdout or "find <collection>" in p.stdout))
check("drop-database", 1, ok("drop-database", "shop")["ok"])

# signing in
port = serve("--auth", KALKIDB_ROOT_USERNAME="root", KALKIDB_ROOT_PASSWORD="p@ss word")
root = {"KALKIDB_URI": f"mongodb://root:p%40ss%20word@127.0.0.1:{port}"}
check("sign-in: nobody", (1, 0, "Unauthorized"), refused(kalki("databases")))
check("sign-in: a wrong password", (4, 0), refused(kalki("databases", KALKIDB_URI=f"mongodb://root:no@127.0.0.1:{port}"))[:2])
check("sign-in", "root", ok("status", **root)["authenticatedUsers"][0]["user"])
check("sign-in: a user made by a command", 1, ok("run", "shop", {"createUser": "agent", "pwd": "secret", "roles": ["read"]}, **root)["ok"])
agent = {"KALKIDB_URI": f"mongodb://agent:secret@127.0.0.1:{port}/shop"}
check("the database of the address counts", 0, ok("count", "t", **agent)["count"])
check("a database before the collection counts more", (1, 0, "Unauthorized"), refused(kalki("find", "other.t", **agent)))
check("a password is needed", (2, 0, "Usage"), refused(kalki("status", f"mongodb://root@127.0.0.1:{port}")))
check("sign-in: the password from the environment", 0, kalki("databases", "--username", "root", "--port", str(port), KALKIDB_URI="", KALKIDB_PASSWORD="p@ss word")[0])
check("a role that only reads", (1, 0, "Unauthorized"), refused(kalki("insert", "t", {}, **agent)))
check("collections of a user with one role", [], ok("collections", **agent)["collections"])
print("\nall is well" if not bad else f"\n{bad} BAD"); sys.exit(bool(bad))
