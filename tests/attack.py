#!/usr/bin/env python3
"""Attacks a server the way a hostile client would, and checks that it keeps its secrets, its limits and its other clients.
usage: attack.py <server binary> <free port> [section]...      sections: rights signin wire slow heavy script crowd leave
       attack.py --other <port> rights                         the same rights on an empty MongoDB started with --auth"""
import base64, hashlib, hmac, os, random, shutil, socket, struct, subprocess, sys, tempfile, threading, time
import bson, pymongo
from pymongo.errors import OperationFailure, PyMongoError

args = sys.argv[1:]
other = args and args[0] == "--other"
binary, port = (None, int(args[1])) if other else (args[0], int(args[1]))
wanted = args[2:]
bad = done = 0
def check(ok, what):
    global bad, done
    done += 1
    if not ok:
        bad += 1
        print("FAILED:", str(what)[:700], flush=True)

class Server:
    def __init__(self, *flags, limit=None):
        self.dir = tempfile.mkdtemp(prefix="attack")
        pre = (lambda: __import__("resource").setrlimit(__import__("resource").RLIMIT_NOFILE, (limit, limit))) if limit else None
        self.log = open(self.dir + ".log", "w+")
        self.p = subprocess.Popen([binary, "--port", str(port), "--dbpath", self.dir, *flags], stdout=self.log, stderr=self.log, preexec_fn=pre)
        for _ in range(100):
            try: socket.create_connection(("127.0.0.1", port), 1).close(); break
            except OSError: time.sleep(.05)
    def text(self): self.log.flush(); return open(self.dir + ".log", errors="replace").read()
    def rss(self): return next(int(l.split()[1]) // 1024 for l in open(f"/proc/{self.p.pid}/status") if l.startswith("VmRSS"))
    def stop(self):
        check(self.p.poll() is None, f"server died: {self.p.returncode} {self.text()[-600:]}")
        self.p.terminate()
        try: check(self.p.wait(30) == 0, "clean stop")
        except subprocess.TimeoutExpired: check(False, "does not stop"); self.p.kill()
        t = self.text()
        check("panicked" not in t, "internal failure: " + "\n".join(l for l in t.splitlines() if "panicked" in l)[:600])
        shutil.rmtree(self.dir); os.unlink(self.dir + ".log")

def client(user=None, pw=None, src="admin", **o):
    if user: o.update(username=user, password=pw, authSource=src)
    return pymongo.MongoClient("127.0.0.1", port, directConnection=True, serverSelectionTimeoutMS=5000, retryReads=False, retryWrites=False, **o)
def code(f):
    try: f(); return 0
    except OperationFailure as e: return e.code
    except PyMongoError as e: return type(e).__name__
def raw(): return socket.create_connection(("127.0.0.1", port), 10)
def msg(doc, op=2013, flags=0): b = struct.pack("<I", flags) + b"\0" + (doc if isinstance(doc, bytes) else bson.encode(doc)); return struct.pack("<iiii", 16 + len(b), 7, 0, op) + b
def take(s):
    h = b""
    while len(h) < 16:
        x = s.recv(16 - len(h))
        if not x: return None
        h += x
    n = struct.unpack("<i", h[:4])[0] - 16; b = b""
    while len(b) < n:
        x = s.recv(n - len(b))
        if not x: return None
        b += x
    return bson.decode(b[5:])
def ask(s, doc): s.sendall(msg(doc)); return take(s)

# ---- who may do what ----

def rights():
    a = client(); a.admin.command("createUser", "root", pwd="rootpw", roles=["root"])
    check(code(lambda: client().admin.command("createUser", "second", pwd="x", roles=["root"])) == 13, "a second user without signing in")
    r = client("root", "rootpw")
    mk = lambda db, name, roles: r[db].command("createUser", name, pwd="pw", roles=roles)
    r.one.c.insert_one({"a": 1}); r.two.secret.insert_one({"k": "SECRET"})
    r.admin.command("createRole", "grantonly", privileges=[{"resource": {"db": "one", "collection": ""}, "actions": ["createUser", "createRole"]}], roles=[])
    r.one.command("createRole", "mine", privileges=[], roles=[])
    r.one.command("createRole", "viewer", privileges=[{"resource": {"db": "one", "collection": "v"}, "actions": ["find", "createCollection", "collMod"]}, {"resource": {"db": "one", "collection": "c"}, "actions": ["find"]}], roles=[])
    mk("one", "ua", ["userAdmin"]); mk("one", "rw", ["readWrite"]); mk("one", "ro", ["read"]); mk("one", "owner", ["dbOwner"]); mk("two", "victim", ["readWrite"])
    mk("one", "viewer", ["viewer"]); mk("admin", "maker", ["grantonly"]); mk("admin", "uaany", ["userAdminAnyDatabase"])
    ua, rw, ro, owner = (client(n, "pw", "one") for n in ("ua", "rw", "ro", "owner")); maker = client("maker", "pw"); viewer = client("viewer", "pw", "one")
    look = [{"$facet": {"a": [{"$lookup": {"from": "hidden", "pipeline": [], "as": "x"}}]}}]
    own = [{"resource": {"db": "one", "collection": ""}, "actions": ["find"]}]; theirs = [{"resource": {"db": "two", "collection": ""}, "actions": ["find"]}]
    root = [{"role": "root", "db": "admin"}]; two = [{"role": "readWrite", "db": "two"}]
    T = [  # who, database, command, code expected (0: allowed, None: anything but allowed)
        (ua, "one", {"createUser": "x1", "pwd": "x", "roles": root}, 13), (ua, "one", {"createUser": "x1", "pwd": "x", "roles": two}, 13), (ua, "one", {"createUser": "x1", "pwd": "x", "roles": ["read"]}, 0),
        (ua, "two", {"createUser": "x1", "pwd": "x", "roles": []}, 13), (ua, "admin", {"createUser": "x1", "pwd": "x", "roles": []}, 13),
        (ua, "one", {"grantRolesToUser": "ua", "roles": root}, 13), (ua, "one", {"grantRolesToUser": "ua", "roles": two}, 13), (ua, "one", {"grantRolesToUser": "x1", "roles": ["readWrite"]}, 0),
        (ua, "one", {"revokeRolesFromUser": "x1", "roles": ["readWrite"]}, 0), (ua, "one", {"revokeRolesFromUser": "x1", "roles": two}, 13),
        (ua, "one", {"updateUser": "ua", "roles": root}, 13), (ua, "one", {"updateUser": "x1", "roles": ["read"]}, 13), (ua, "one", {"updateUser": "x1", "pwd": "y"}, 0),
        (ua, "one", {"createRole": "r1", "privileges": [], "roles": root}, None), (ua, "one", {"createRole": "r1", "privileges": theirs, "roles": []}, None), (ua, "one", {"createRole": "r1", "privileges": [{"resource": {"cluster": True}, "actions": ["shutdown"]}], "roles": []}, None),
        (ua, "one", {"createRole": "r1", "privileges": own, "roles": ["read"]}, 0), (ua, "one", {"grantRolesToRole": "r1", "roles": two}, None), (ua, "one", {"grantPrivilegesToRole": "r1", "privileges": theirs}, None), (ua, "one", {"grantPrivilegesToRole": "r1", "privileges": own}, 0),
        (ua, "one", {"updateRole": "r1", "privileges": own}, 13), (ua, "one", {"revokePrivilegesFromRole": "r1", "privileges": own}, 0), (ua, "one", {"dropRole": "r1"}, 0),
        (maker, "one", {"createUser": "x2", "pwd": "x", "roles": ["read"]}, 13), (maker, "one", {"createUser": "x2", "pwd": "x", "roles": []}, 0), (maker, "one", {"createRole": "r2", "privileges": own, "roles": []}, 13), (maker, "one", {"createRole": "r2", "privileges": [], "roles": ["read"]}, 13),
        (rw, "one", {"createUser": "x3", "pwd": "x", "roles": []}, 13), (rw, "one", {"updateUser": "rw", "pwd": "new"}, 13), (rw, "one", {"updateUser": "rw", "roles": ["dbOwner"]}, 13), (rw, "one", {"grantRolesToUser": "rw", "roles": ["dbOwner"]}, 13),
        (rw, "one", {"usersInfo": "rw"}, 0), (rw, "one", {"usersInfo": "ua"}, 13), (rw, "one", {"usersInfo": 1}, 13), (rw, "one", {"usersInfo": {"user": "victim", "db": "two"}}, 13), (rw, "one", {"usersInfo": {"user": "rw", "db": "two"}}, 13), (rw, "one", {"usersInfo": [{"user": "rw", "db": "one"}, {"user": "victim", "db": "two"}]}, 13),
        (rw, "one", {"usersInfo": {"forAllDBs": True}}, 13), (ua, "one", {"usersInfo": {"forAllDBs": True}}, 13), (ua, "one", {"usersInfo": 1}, 0), (ua, "one", {"rolesInfo": {"role": "x", "db": "two"}}, 13),
        (rw, "one", {"find": "c"}, 0), (rw, "two", {"find": "secret"}, 13), (rw, "one", {"aggregate": "c", "pipeline": [{"$lookup": {"from": "system.users", "pipeline": [], "as": "x"}}], "cursor": {}}, None),
        (ro, "one", {"insert": "c", "documents": [{"a": 1}]}, 13), (ro, "one", {"update": "c", "updates": [{"q": {}, "u": {"$set": {"a": 2}}, "upsert": True}]}, 13), (ro, "one", {"findAndModify": "c", "query": {}, "remove": True}, 13), (ro, "one", {"aggregate": "c", "pipeline": [{"$out": "d"}], "cursor": {}}, None), (ro, "one", {"aggregate": "c", "pipeline": [{"$merge": "d"}], "cursor": {}}, None),
        (ro, "one", {"drop": "c"}, 13), (ro, "one", {"createIndexes": "c", "indexes": [{"key": {"a": 1}, "name": "a"}]}, 13), (ro, "one", {"collMod": "c"}, 13), (ro, "one", {"dropDatabase": 1}, 13), (ro, "one", {"profile": 2}, 13), (rw, "one", {"dropDatabase": 1}, 13),
        (rw, "admin", {"renameCollection": "two.secret", "to": "one.stolen"}, 13), (rw, "admin", {"renameCollection": "one.c", "to": "two.c"}, 13), (owner, "admin", {"renameCollection": "two.secret", "to": "one.stolen"}, 13),
        # a view must not show its maker what they may not read
        (viewer, "one", {"create": "v", "viewOn": "hidden", "pipeline": []}, 13), (viewer, "one", {"create": "v", "viewOn": "c", "pipeline": look}, 13), (viewer, "one", {"create": "v", "viewOn": "c", "pipeline": []}, 0),
        (viewer, "one", {"collMod": "v", "viewOn": "hidden", "pipeline": []}, 13), (viewer, "one", {"collMod": "v", "viewOn": "c", "pipeline": look}, 13), (viewer, "one", {"collMod": "v", "pipeline": look}, None), (viewer, "one", {"find": "v"}, 0),
        (rw, "one", {"insert": "system.views", "documents": [{"_id": "one.w", "viewOn": "c", "pipeline": []}]}, None),
        (owner, "admin", {"shutdown": 1}, 13), (owner, "admin", {"setParameter": 1, "logLevel": 1}, 13), (owner, "admin", {"currentOp": 1}, 13), (owner, "admin", {"fsync": 1}, 13), (owner, "admin", {"getLog": "global"}, 13), (owner, "admin", {"killOp": 1, "op": 1}, 13), (owner, "one", {"createUser": "x4", "pwd": "x", "roles": [{"role": "readAnyDatabase", "db": "admin"}]}, 13),
        (owner, "one", {"insert": "system.users", "documents": [{"a": 1}]}, None), (r, "admin", {"insert": "system.users", "documents": [{"a": 1}]}, None), (r, "admin", {"update": "system.users", "updates": [{"q": {}, "u": {"$unset": {"credentials": 1}}}]}, None), (client("uaany", "pw"), "admin", {"update": "system.users", "updates": [{"q": {}, "u": {"$set": {"roles": []}}}]}, 13), (owner, "one", {"insert": "system.profile", "documents": [{"a": 1}]}, None),
    ]
    for who, db, cmd, want in T:
        if other and who is r: continue  # there root may write to the system collections
        got = code(lambda: who[db].command(cmd))
        check(got == want if want is not None else got != 0, f"{db} {cmd}: expected {want}, got {got}")
    # a role taken away, a user dropped: rights end at once, also on connections already signed in
    check(code(lambda: rw.one.c.find_one()) == 0, "before"); r.one.command("revokeRolesFromUser", "rw", roles=["readWrite"]); check(code(lambda: rw.one.c.find_one()) == 13, "rights stay after revoke")
    cur = ro.one.c.aggregate([{"$unwind": "$a"}], batchSize=1); r.one.c.insert_many([{"a": i} for i in range(500)]); f = ro.one.c.find({}, batch_size=2); next(f); cid = f.cursor_id
    check(code(lambda: owner.one.command("getMore", cid, collection="c")) != 0, "another user's cursor can be read"); check(code(lambda: owner.two.command("getMore", cid, collection="secret")) != 0, "cursor through another database")
    r.one.command("dropUser", "ro"); check(code(lambda: ro.one.c.find_one()) == 13, "rights stay after dropUser"); check(code(lambda: list(f)) != 0, "a dropped user's cursor goes on"); del cur
    u = r.one.command("usersInfo", "ua"); check("credentials" not in str(u) and "storedKey" not in str(u), "credentials shown unasked")
    check(code(lambda: client("uaany", "pw").admin.command("usersInfo", {"forAllDBs": True})) == 0, "all users for their admin")
    if other: return
    for db, c in [("one", {"insert": "system.x", "documents": [{}]}), ("one", {"create": "system.x"})]: check(code(lambda: r[db].command(c)) in (73, 13), f"{c}")
    # names that point elsewhere
    s = raw(); sock_auth(s, "owner", "pw", "one")
    for db in ["two.secret", "one\0two", "", ".", "a/b", "../x", "$x", "a b", "x" * 64, 'a"b']: x = ask(s, {"find": "secret", "$db": db}); check(x is None or x["ok"] == 0, f"database {db!r}: {x}")
    # secrets in what others can see
    r.one.command("profile", 2); r.one.command("createUser", "seen", pwd="HUSH-HUSH", roles=[]); r.one.command("updateUser", "seen", pwd="HUSH-HUSH2")
    try: ro2 = client("owner", "pw", "one"); ro2.two.command("createUser", "z", pwd="HUSH-HUSH3", roles=[])
    except OperationFailure as e: check("HUSH" not in str(e), "password in an error")
    check("HUSH" not in str(list(r.one["system.profile"].find())), "password in the profiler"); r.one.command("profile", 0)
    check("HUSH" not in server.text(), "password in the log")
    # what cannot be stored must change nothing
    deep = {}
    for _ in range(170): deep = {"a": deep}
    got = code(lambda: r.one.command("createUser", "deep", pwd="x", roles=[], customData=deep)); check(got == 0 or r.one.command("usersInfo", "deep")["users"] == [], "user kept after a failed save")
    code(lambda: r.one.command("createIndexes", "c", indexes=[{"key": {"zz": 1}, "name": "zz", "partialFilterExpression": {"a": {"$eq": deep}}}]))
    r.one.command("usersInfo", 1), list(r.one.c.list_indexes())   # the server still answers

def sock_auth(s, user, pw, db, cheat=None):
    """SCRAM-SHA-256 by hand; cheat names a step to do wrong."""
    nonce = base64.b64encode(os.urandom(18)).decode(); bare = f"n={user},r={nonce}"
    a = ask(s, {"saslStart": 1, "mechanism": "SCRAM-SHA-256", "payload": ("n,," + bare).encode(), "options": {"skipEmptyExchange": True}, "$db": db})
    if a is None or a["ok"] == 0: return a
    first = a["payload"].decode(); p = dict(x.split("=", 1) for x in first.split(","))
    salted = hashlib.pbkdf2_hmac("sha256", pw.encode(), base64.b64decode(p["s"]), int(p["i"])); ck = hmac.digest(salted, b"Client Key", "sha256"); sk = hashlib.sha256(ck).digest()
    r = p["r"] if cheat != "nonce" else p["r"][:-1]
    last = f"c=biws,r={r}"; full = f"{bare},{first},{last}".encode()
    if cheat == "zero": sk = bytes(32); ck = bytes(32)
    proof = bytes(x ^ y for x, y in zip(ck, hmac.digest(sk, full, "sha256")))
    if cheat == "short": proof = proof[:5]
    if cheat == "empty": proof = b""
    final = f"{last},p={base64.b64encode(proof).decode()}".encode()
    if cheat == "keep": return a, final
    return ask(s, {"saslContinue": 1, "conversationId": 1, "payload": final, "$db": db})

# ---- signing in ----

def signin():
    client().admin.command("createUser", "root", pwd="right horse", roles=["root"])
    probe = {"listDatabases": 1, "$db": "admin"}
    for name, pw, db, cheat in [("root", "wrong", "admin", None), ("root", "", "admin", None), ("nobody", "x", "admin", None), ("nobody", "x", "admin", "zero"), ("root", "right horse", "admin", "nonce"), ("root", "right horse", "admin", "zero"), ("root", "right horse", "admin", "short"), ("root", "right horse", "admin", "empty"), ("root", "right horse", "other", None), ("ro,ot", "x", "admin", None)]:
        s = raw(); x = sock_auth(s, name, pw, db, cheat); check(x is None or x["ok"] == 0, f"signed in as {name} {cheat}: {x}")
        x = ask(s, probe); check(x is None or x.get("code") == 13, f"rights after a failed sign-in {cheat}: {x}")
    s = raw(); x = sock_auth(s, "root", "right horse", "admin"); check(x["ok"] == 1, x); check(ask(s, probe)["ok"] == 1, "signed in")
    # a proof seen on one connection is worth nothing on another, nor twice
    a = raw(); st, final = sock_auth(a, "root", "right horse", "admin", "keep"); b = raw(); ask(b, {"saslStart": 1, "mechanism": "SCRAM-SHA-256", "payload": b"n,,n=root,r=abcdef", "$db": "admin"})
    for x in (b, raw()): y = ask(x, {"saslContinue": 1, "conversationId": 1, "payload": final, "$db": "admin"}); check(y["ok"] == 0, "proof replayed"); check(ask(x, probe)["code"] == 13, "replay gave rights")
    # names cannot be tried out: known and unknown ones look alike, and stay the same when asked again
    def salt(n): s = raw(); return dict(x.split("=", 1) for x in ask(s, {"saslStart": 1, "mechanism": "SCRAM-SHA-256", "payload": f"n,,n={n},r=abcdef".encode(), "$db": "admin"})["payload"].decode().split(","))
    k, u = salt("root"), salt("ghost"); check(len(k["s"]) == len(u["s"]) and k["i"] == u["i"] and salt("ghost")["s"] == u["s"] and salt("root")["s"] == k["s"], "unknown names can be told apart")
    h = [ask(raw(), {"hello": 1, "saslSupportedMechs": f"admin.{n}", "$db": "admin"}).get("saslSupportedMechs") for n in ("root", "ghost")]; check(h[0] == h[1], f"hello tells names apart {h}")
    # strange payloads
    R = random.Random(1)
    for i in range(400):
        s = raw(); p = R.choice([b"", b"n,,", b"n,,n=,r=", b"n,,n=root", b"y,,n=root,r=x", b"p=tls-unique,,n=root,r=x", b"\xff" * 40, b"n,,n=root,r=" + b"a" * 30000, os.urandom(R.randrange(60)), b"n," * 20, "n,,n=рoot,r=x".encode()])
        x = ask(s, {R.choice(["saslStart", "saslContinue"]): 1, "conversationId": R.choice([1, -1, "x"]), "mechanism": R.choice(["SCRAM-SHA-256", "PLAIN", "SCRAM-SHA-1", 5]), "payload": p if R.random() < .9 else R.choice([1, "x", {}, None]), "$db": "admin"})
        if x and x["ok"]: x = ask(s, {"saslContinue": 1, "conversationId": 1, "payload": os.urandom(R.randrange(80)), "$db": "admin"}); check(x is None or x["ok"] == 0, "random proof taken")
        x = ask(s, probe); check(x is None or x.get("code") == 13, "rights from a strange payload"); s.close()
    # everything but signing in is refused before it, whatever the command
    s = raw()
    free = {"hello", "isMaster", "ping", "connectionStatus", "whatsmyuri"}
    for c in "find insert update delete aggregate count distinct findAndModify getMore killCursors explain drop create createIndexes dropIndexes listCollections listIndexes listDatabases dropDatabase renameCollection collMod collStats dbStats dataSize validate compact fsync profile currentOp killOp createUser updateUser dropUser usersInfo createRole rolesInfo grantRolesToUser serverStatus getParameter setParameter getLog getCmdLineOpts hostInfo buildInfo shutdown replSetGetStatus bulkWrite".split():
        x = ask(s, {c: "x", "$db": "admin", "cursor": {}, "pipeline": [], "documents": [{}], "updates": [{"q": {}, "u": {}}], "deletes": [{"q": {}, "limit": 0}], "indexes": [{"key": {"a": 1}, "name": "a"}]})
        check(x["ok"] == 0 and x["code"] in (13, 59, 40415), f"{c} without signing in: {x}")
    # guessing: thousands of tries cost the server little and do not lock the real user out
    t = time.time(); n = [0]
    def guess():
        s = raw()
        for i in range(500): x = sock_guess(s); n[0] += x["ok"] == 0
    def sock_guess(s): ask(s, {"saslStart": 1, "mechanism": "SCRAM-SHA-256", "payload": b"n,,n=root,r=abcdef", "$db": "admin"}); return ask(s, {"saslContinue": 1, "conversationId": 1, "payload": b"c=biws,r=abcdef,p=" + base64.b64encode(os.urandom(32)), "$db": "admin"})
    th = [threading.Thread(target=guess) for _ in range(8)]; [x.start() for x in th]
    lat = []
    c = client("root", "right horse")
    while any(x.is_alive() for x in th): t0 = time.time(); c.admin.command("ping"); lat.append(time.time() - t0); time.sleep(.01)
    [x.join() for x in th]; check(n[0] == 4000, f"guesses refused: {n}"); check(max(lat) < .5, f"others waited {max(lat)} s during guessing"); check(server.text().count("sign-in failed") <= time.time() - t + 12, "log flooded")

# ---- the wire ----

def wire():
    client().admin.command("createUser", "root", pwd="pw", roles=["root"])
    c = client("root", "pw"); base = server.rss()
    def dead(s):
        s.settimeout(5)
        try: return s.recv(1) == b""
        except ConnectionError: return True
        except TimeoutError: return False
    # strangers may not make the server set memory aside
    socks = []
    for i in range(200):
        s = raw(); s.sendall(struct.pack("<iiii", 48_000_000, 1, 0, 2013)); socks.append(s)
    check(all(dead(s) for s in socks), "a stranger's 48 MB message is awaited"); check(server.rss() < base + 30, f"memory {base} to {server.rss()} MB")
    for n in (0, 1, 15, -1, -2**31, 2**31 - 1): s = raw(); s.sendall(struct.pack("<iiii", n, 1, 0, 2013)); check(dead(s), f"length {n}")
    # slow and half messages
    slow = [raw() for _ in range(300)]
    whole = msg({"hello": 1, "$db": "admin"})
    for s in slow: s.sendall(whole[:10])
    t = time.time(); c.admin.command("ping"); check(time.time() - t < .2, "slow senders hold others up")
    for i in range(10, len(whole)):
        for s in slow[:20]: s.sendall(whole[i:i + 1])
    check(all(take(s)["ok"] == 1 for s in slow[:20]), "a message in single bytes"); [s.close() for s in slow]
    # replies nobody reads
    c.t.big.insert_many([{"x": "y" * 1_000_000} for _ in range(15)])
    lazy = []
    for i in range(20):
        s = raw(); sock_auth(s, "root", "pw", "admin")
        s.sendall(msg({"find": "big", "$db": "t"}) * 50); lazy.append(s)
    time.sleep(1); m = server.rss(); check(m < base + 20 * 2 * 16 + 200, f"unread replies pile up: {m} MB"); t = time.time(); c.admin.command("ping"); check(time.time() - t < .3, "unread replies hold others up"); [s.close() for s in lazy]
    # connections coming and going while commands run: no reply may reach the wrong client
    stop = time.time() + 6; wrong = []
    def churn(k):
        R = random.Random(k); i = 0
        while time.time() < stop:
            s = raw(); sock_auth(s, "root", "pw", "admin")
            for _ in range(R.randrange(1, 6)):
                i += 1; tag = f"{k}-{i}"
                s.sendall(msg({"aggregate": 1, "pipeline": [{"$documents": [{"t": tag}]}, *([{"$set": {"z": {"$size": {"$range": [0, 200000]}}}}] if R.random() < .3 else [])], "cursor": {}, "$db": "t"}))
                if R.random() < .3: break  # leaves without waiting
                x = take(s)
                if not x or x.get("ok") != 1 or x["cursor"]["firstBatch"][0]["t"] != tag: wrong.append((tag, x)); break
            s.close()
    th = [threading.Thread(target=churn, args=(k,)) for k in range(24)]; [x.start() for x in th]; [x.join() for x in th]
    check(not wrong, f"wrong replies {wrong[:2]}")
    # malformed documents in a signed-in session
    s = raw(); sock_auth(s, "root", "pw", "admin")
    good = bson.encode({"find": "big", "filter": {"a": [1, {"b": "ccc"}]}, "$db": "t", "limit": 1})
    R = random.Random(5)
    for i in range(3000):
        d = bytearray(good)
        for _ in range(R.randrange(1, 4)): d[R.randrange(len(d))] = R.randrange(256)
        try:
            s.sendall(msg(bytes(d)))
            if take(s) is None: raise ConnectionError
        except (ConnectionError, bson.errors.BSONError, UnicodeDecodeError): s = raw(); sock_auth(s, "root", "pw", "admin")

# ---- commands made to be expensive ----

def nest(n, leaf=1, k="a"):
    for _ in range(n): leaf = {k: leaf}
    return leaf
def scripts(d):
    """JavaScript, JSON schemas, patterns and shapes that try to run for ever, to fill the memory or to break the engine."""
    js = lambda body, *a: lambda: list(d.one.aggregate([{"$project": {"r": {"$function": {"body": body, "args": list(a), "lang": "js"}}}}]))
    where = lambda f, c="c": lambda: list(d[c].find({"$where": f}))
    acc = lambda **k: lambda: list(d.c.aggregate([{"$group": {"_id": "$a", "r": {"$accumulator": {"init": "function(){return []}", "accumulate": "function(s,x){s.push(x);return s}", "accumulateArgs": ["$s"], "merge": "function(a,b){return a.concat(b)}", "lang": "js", **k}}}}]))
    rx = lambda p, o="", c="one": lambda: list(d[c].find({"s": {"$regex": p, "$options": o}}))
    ring = [[100 * __import__("math").cos(i / 5000 * 6.283), 50 * __import__("math").sin(i / 5000 * 6.283)] for i in range(5000)]; ring.append(ring[0])
    geo = lambda g, op="$geoWithin": lambda: list(d.p.find({"g": {op: {"$geometry": g}}}))
    d.p.insert_many([{"g": {"type": "Polygon", "coordinates": [ring]}} for _ in range(5)] + [{"g": {"type": "Point", "coordinates": [i / 10, i / 20]}} for i in range(1000)])
    deep = lambda n, a, b: a * n + "1" + b * n
    schema = {"bsonType": "object"}
    for _ in range(35): schema = {"anyOf": [schema, schema], "properties": {"l": {"items": {"minimum": 0}}}} if len(bson.encode(schema)) < 200_000 else {"not": schema}
    A = {
        "for ever": js("function(){for(;;);}"), "sleeps": js("function(){sleep(1e9)}"), "for ever in where": where("while(true){}"), "caught for ever": js("function(){for(;;){try{for(;;);}catch(e){}finally{continue}}}"), "calls itself": js("function f(){return f()}"), "calls itself, caught": js("function f(){try{return f()}catch(e){return f()}}"),
        "toString of itself": js("function(){var o={};o.toString=function(){return ''+o};return ''+o}"), "getter of itself": js("function(){var o={get a(){return this.a}};return o.a}"), "valueOf of itself": js("function(){var o={valueOf(){return +this}};return +o}"),
        "string doubles": js("function(){var s='x';for(;;)s+=s}"), "strings kept": js("function(){var a=[];for(;;)a.push('x'.repeat(1e6)+a.length)}"), "array grows": js("function(){var a=[];for(;;)a.push({a:[1,2,3]})}"), "repeat": js("function(){return 'x'.repeat(2**30)}"), "padStart": js("function(){return ''.padStart(2**31,'ab')}"),
        "array of 4e9": js("function(){return new Array(4294967295).fill(0)}"), "length set": js("function(){var a=[];a.length=4294967295;return a.map(x=>1).join()}"), "join": js("function(){return new Array(1e8).join('abcdefgh')}"), "concat": js("function(){var a=[1];for(;;)a=a.concat(a)}"), "flat of itself": js("function(){var a=[];a.push(a);return a.flat(Infinity)}"), "holds itself": js("function(){var a={};a.a=a;return a}"), "array in itself": js("function(){var a=[];a[0]=a;return a.toString()+a}"),
        "stringify itself": js("function(){var a={};a.a=a;return JSON.stringify(a)}"), "deep result": js("function(){var a={};for(var i=0;i<1e6;i++)a={a:a};return a}"), "deep stringify": js("function(){var a=[];for(var i=0;i<1e6;i++)a=[a];return JSON.stringify(a)}"), "deep parse": js("function(){return JSON.parse('['.repeat(1e6))}"), "deep parse of objects": js("function(){return JSON.parse('{\"a\":'.repeat(1e6)+'1'+'}'.repeat(1e6))}"), "deep and dropped": js("function(){var a=null;for(var i=0;i<3e6;i++)a={n:a};return 1}"),
        "chain of prototypes": js("function(){var a={};for(var i=0;i<1e6;i++)a=Object.create(a);return a.zz}"), "bound a million times": js("function(){var f=()=>1;for(var i=0;i<1e6;i++)f=f.bind(1);return f()}"), "closures": js("function(){var f=()=>1;for(let i=0;i<1e6;i++){let g=f;f=()=>g()}return f()}"),
        "sort that lies": js("function(){var a=[];for(var i=0;i<5000;i++)a.push(i*7919%5000);a.sort(()=>Math.random()-.5);a.sort(()=>1);a.sort(()=>-1);a.sort(()=>NaN);return a.length}"), "sort that changes": js("function(){var a=[];for(var i=0;i<1000;i++)a.push(i);a.sort((x,y)=>{a.length=0;a.push(1);return y-x});return a.length}"), "sort that throws": js("function(){[3,2,1].sort(()=>{throw 1})}"),
        "splice in forEach": js("function(){var a=[1,2,3];a.forEach(()=>{a.splice(0,1);a.push(1,2)});return a.length}"), "replace grows": js("function(){return 'a'.repeat(1e5).replace(/a/g,()=>'b'.repeat(1e5))}"), "replace by $&": js("function(){return 'a'.repeat(1e6).replace(/a/g,\"$`\")}"), "pattern in script": js("function(){return /^(a+)+$/.test('a'.repeat(50)+'!')}"), "pattern made in script": js("function(){return new RegExp('('.repeat(1e5)+')'.repeat(1e5)).test('a')}"),
        "deep brackets": js("function(){return " + deep(100_000, "(", ")") + "}"), "deep arrays": js("function(){return " + deep(100_000, "[", "]") + "}"), "deep blocks": js("function(){" + deep(100_000, "{", "}") + "}"), "deep functions": js("function(){return " + "()=>" * 100_000 + "1}"), "long sum": js("function(){return 1" + "+1" * 300_000 + "}"), "many nots": js("function(){return " + "!" * 300_000 + "1}"), "many powers": js("function(){return " + "2**" * 100_000 + "1}"), "many conditions": js("function(){return " + "1?1:" * 100_000 + "1}"), "many dots": js("function(){return a" + ".a" * 300_000 + "}"), "many elses": js("function(){" + "if(0);else " * 100_000 + ";}"), "deep templates": js("function(){return " + "`${" * 20_000 + "1" + "}`" * 20_000 + "}"), "deep patterns": js("function(){var " + "[" * 50_000 + "a" + "]" * 50_000 + "=1}"), "broken": js("function(){\x00\ud7ff`${"),
        "eval for ever": js("function(){var s='eval(s)';return eval(s)}"), "Function": js("function(){return Function('for(;;);')()}"), "spread": js("function(){return Math.max(...new Array(1e7).fill(1))}"), "apply": js("function(){return Math.max.apply(null,{length:4e9})}"), "generator for ever": js("function(){function*g(){for(;;)yield 1}return [...g()]}"), "generator in itself": js("function(){function*g(){yield* g()}return [...g()]}"), "iterator lies": js("function(){return Array.from({[Symbol.iterator]:()=>({next:()=>({})})})}"), "map grows while read": js("function(){var m=new Map([[1,1]]);for(var [k] of m)m.set(k+1,1);return 1}"), "numbers": js("function(){return [1e21.toString(36),(0.1).toFixed(100),(1e300).toFixed(100),(123.456).toPrecision(100),(5e-324).toString(2)]}"), "wrong digits": js("function(){return (1).toFixed(1e9)}"), "date": js("function(){return new Date(8.64e15+1).toISOString()}"), "prototype broken": js("function(){Object.prototype.a=1;Array.prototype.push=null;Function.prototype.call=null;return {b:[1]}}"), "global broken": js("function(){Object=null;Array=null;JSON=null;return [{}]}"), "after it": js("function(){return Object.keys({a:1})}"),
        "accumulator grows": acc(accumulate="function(s,x){s.push(x+x+x+x);return s.concat(s)}"), "accumulator for ever": acc(merge="function(a,b){for(;;);}", accumulate="function(){for(;;);}"), "where over all": where("function(){for(var i=0;i<1e5;i++);return this.a==3}"), "reads what is not there": js("function(){return db.x.find()}"), "large argument": js("function(x){return x.length}", "$big"), "changes its argument": js("function(x){for(;;)x.push(x.length)}", "$l"),
        "deep pattern": rx("(" * 100_000 + ")" * 100_000), "deep open pattern": rx("(" * 100_000), "counts of counts": rx("((((a{1000}){1000}){1000}){1000})"), "classes": rx("[" + "a-z" * 100_000 + "]"), "backward": rx("(?<=(a+)+)b"), "ahead": rx("(?=(a+)+$)(?=(a*)*b)"), "again and again": rx(r"(a*)*\1*\1*\1*b"), "itself": rx("(?R)*a|(?1)(a)"), "itself for ever": rx("(?R)"), "atomic": rx("(?>(a+)+)+b"), "letters": rx(r"(\p{L}+)+\d", "i"), "many choices": rx("|".join(str(i) + "a*" for i in range(30_000)), "", "c"),
        "schema of schemas": lambda: list(d.one.find({"$jsonSchema": schema})), "schema of patterns": lambda: list(d.one.find({"$jsonSchema": {"patternProperties": {"^(a+)+$" + str(i): {} for i in range(1000)}}})), "unique items": lambda: list(d.one.find({"$jsonSchema": {"properties": {"l": {"uniqueItems": True}, "m": {"uniqueItems": True}, "strs": {"uniqueItems": True}}}})), "enum": lambda: list(d.c.find({"$jsonSchema": {"properties": {"a": {"enum": list(range(200_000))}}}})), "multiple of": lambda: list(d.c.find({"$jsonSchema": {"properties": {"a": {"multipleOf": 5e-324}}}})),
        "large ring": geo({"type": "Polygon", "coordinates": [ring]}), "large rings meet": geo({"type": "Polygon", "coordinates": [ring]}, "$geoIntersects"), "crossing ring": geo({"type": "Polygon", "coordinates": [[[(i * 7919 % 170), (i * 6007 % 80)] for i in range(3000)] + [[0, 0]]]}), "wrong numbers": geo({"type": "Polygon", "coordinates": [[[float("nan"), 1], [float("inf"), 2], [1, float("-inf")], [float("nan"), 1]]]}), "flat ring": geo({"type": "Polygon", "coordinates": [[[0, 0], [0, 0], [0, 0], [0, 0]]]}), "poles": geo({"type": "Polygon", "coordinates": [[[0, 90], [180, 90], [-180, -90], [0, 90]]]}), "circle": lambda: list(d.p.find({"g": {"$geoWithin": {"$centerSphere": [[0, 0], 1e308]}}})), "no circle": lambda: list(d.p.find({"g": {"$geoWithin": {"$center": [[0, 0], float("nan")]}}})), "deep coordinates": geo({"type": "Polygon", "coordinates": nest(80)}), "many shapes": geo({"type": "GeometryCollection", "geometries": [{"type": "Polygon", "coordinates": [ring]}] * 20}, "$geoIntersects"),
    }
    return A
def script(): heavy(scripts)
def slow():
    """Clients that do not read their replies must not fill the memory, and it is they who have to go."""
    c = client(); c.t.big.insert_many([{"_id": i, "x": "y" * 1_000_000} for i in range(15)])
    whole, base = msg({"find": "big", "batchSize": 15, "$db": "t"}), server.rss()
    def lazy(*m):
        s = socket.socket(); s.setsockopt(socket.SOL_SOCKET, socket.SO_RCVBUF, 65536); s.settimeout(10); s.connect(("127.0.0.1", port))
        s.sendall(b"".join(m)); return s
    def closed(s):
        """Did the server close it? Reads what had been sent before."""
        try:
            while s.recv(1 << 20): pass
            return True
        except TimeoutError: return False
        except OSError: return True
    said = lambda: server.text().count("the slowest reader")
    # twelve keep all that is allowed; then five busy clients need up to 75 MB of it
    idle = [lazy(whole) for _ in range(12)]; time.sleep(1); wrong, reads = [], [0]
    def busy():
        try:
            k = client()
            for _ in range(40):
                if len(list(k.t.big.find(batch_size=15))) != 15: wrong.append("documents are missing")
                reads[0] += 1
        except PyMongoError as e: wrong.append(repr(e)[:200])
    th = [threading.Thread(target=busy) for _ in range(5)]; [t.start() for t in th]; [t.join() for t in th]
    check(not wrong and reads[0] == 200, f"clients that read are closed instead of those that don't: {reads[0]} of 200 reads, {wrong[:2]}")
    check(server.p.poll() is None and 1 <= said() <= 12, f"{said()} connections closed")
    # a crowd: the memory stays within the limit, and most of them go
    crowd = [lazy(whole) for _ in range(40)]; time.sleep(2)
    m = server.rss(); check(m < base + 100 + 120, f"unread replies pile up: {base} to {m} MB")
    t = time.time(); c.admin.command("ping"); check(time.time() - t < .3, "unread replies hold others up")
    n = said(); check(n >= 30, f"only {n} of 52 were closed")
    # unread replies are not counted as memory of commands
    check(code(lambda: list(c.t.big.aggregate([{"$group": {"_id": None, "x": {"$push": "$x"}}}, {"$project": {"n": {"$size": "$x"}}}]))) == 0, "a command fails because others do not read")
    for s in crowd: s.settimeout(.5)
    n = sum(closed(s) for s in crowd); check(n >= 30, f"{n} of 40 see the end of their connection"); [s.close() for s in idle + crowd]
    # one alone may take its time, and gets all of it
    s = lazy(whole); time.sleep(1); x = take(s); check(x and len(x["cursor"]["firstBatch"]) == 15, "a slow reader on its own"); s.close()

def heavy(kinds=None):
    client().admin.command("createUser", "root", pwd="pw", roles=["root"]); c = client("root", "pw", socketTimeoutMS=60000)
    d = c.h
    d.c.insert_many([{"_id": i, "a": i % 7, "s": "a" * 200 + str(i), "arr": list(range(30))} for i in range(3000)])
    d.one.insert_one({"_id": 1, "s": "a" * 40 + "!", "big": "x" * 1_000_000, "l": list(range(100_000)), "strs": ["ab" * 5] * 1000, "m": [[i % 3 for i in range(200)] for _ in range(200)]}); d.c.create_index("a")
    x10 = lambda e, n: e if n == 0 else {"$concatArrays": [x10(e, n - 1)] * 10} if n < 3 else {"$reduce": {"input": {"$range": [0, 10 ** min(n, 7)]}, "initialValue": [], "in": {"$concatArrays": ["$$value", "$$value", [1]]}}}
    walk = lambda n: {".".join(["0"] * n): 1}
    agg = lambda p, coll="one", **k: lambda: list(d[coll].aggregate(p, **k))
    expr = lambda e, coll="one", **k: agg([{"$project": {"r": e}}], coll, **k)
    A = {
        "regex backtracking": lambda: list(d.one.find({"s": {"$regex": "^(a+)+$"}})), "regex backtracking over all": lambda: list(d.c.find({"s": {"$regex": "(a*)*(a*)*b$"}})), "regex nested counts": lambda: list(d.one.find({"s": {"$regex": "((a{1,200}){1,200}){1,200}b"}})), "regex long": lambda: list(d.one.find({"big": {"$regex": "x*x*x*x*y"}})), "regex huge": lambda: list(d.one.find({"s": {"$regex": "(" * 30000}})),
        "regex lookbehind": lambda: list(d.one.find({"big": {"$regex": "(?<=x*)y"}})), "regexFindAll": expr({"$size": {"$regexFindAll": {"input": "$big", "regex": ""}}}),
        "doubling string": expr({"$reduce": {"input": {"$range": [0, 60]}, "initialValue": "x", "in": {"$concat": ["$$value", "$$value"]}}}), "doubling array": expr(x10("$l", 7)), "ten to the nine loop": expr({"$size": {"$map": {"input": {"$range": [0, 30000]}, "in": {"$size": {"$map": {"input": {"$range": [0, 30000]}, "in": 1}}}}}}),
        "range": expr({"$range": [0, 2**31 - 1]}), "replaceAll grows": expr({"$replaceAll": {"input": "$big", "find": "x", "replacement": "$big"}}), "setUnion": expr({"$size": {"$setUnion": ["$l"] * 300}}), "setIntersection": expr({"$size": {"$setIntersection": ["$l", {"$reverseArray": "$l"}]}}), "indexOfArray": expr({"$map": {"input": "$l", "in": {"$indexOfArray": ["$l", -1]}}}), "in": expr({"$map": {"input": "$l", "in": {"$in": [-1, "$l"]}}}),
        "sortArray": expr({"$map": {"input": {"$range": [0, 3000]}, "in": {"$size": {"$sortArray": {"input": "$l", "sortBy": -1}}}}}), "deep reduce": expr({"$reduce": {"input": {"$range": [0, 5000]}, "initialValue": {}, "in": {"a": "$$value"}}}), "split": expr({"$size": {"$split": ["$big", "x"]}}), "zip": expr({"$zip": {"inputs": ["$l"] * 500}}), "deep literal": lambda: list(d.one.aggregate([{"$project": {"r": nest(90, 1, "$abs")}}])),
        "lookup squared": agg([{"$lookup": {"from": "c", "pipeline": [{"$lookup": {"from": "c", "pipeline": [], "as": "y"}}], "as": "x"}}], "c"), "lookup large": agg([{"$lookup": {"from": "one", "pipeline": [], "as": f"x{i}"}} for i in range(100)]), "unwind cubed": agg([{"$project": {"l": 1, "k": "$l", "j": "$l"}}, {"$unwind": "$l"}, {"$unwind": "$k"}, {"$unwind": "$j"}, {"$count": "n"}]),
        "push everything": agg([{"$unwind": "$l"}, {"$group": {"_id": None, "x": {"$push": "$$ROOT"}}}]), "groups of large ids": agg([{"$unwind": "$l"}, {"$group": {"_id": {"l": "$l", "b": "$big"}}}]), "sort large": agg([{"$unwind": "$l"}, {"$sort": {"l": -1}}]), "sort then": agg([{"$unwind": "$l"}, {"$set": {"q": {"$multiply": ["$l", -1]}}}, {"$sort": {"q": 1}}]), "addToSet": agg([{"$unwind": "$l"}, {"$group": {"_id": None, "x": {"$addToSet": {"a": "$l", "b": "$big"}}}}]),
        "windows": agg([{"$unwind": "$l"}, {"$project": {"l": 1}}, {"$setWindowFields": {"sortBy": {"l": 1}, "output": {"x": {"$push": "$l", "window": {"documents": ["unbounded", "current"]}}}}}]), "window sums": agg([{"$unwind": "$l"}, {"$project": {"l": 1}}, {"$setWindowFields": {"sortBy": {"l": 1}, "output": {"x": {"$sum": "$l", "window": {"documents": [-40000, 40000]}}}}}]), "facet": agg([{"$facet": {f"f{i}": [{"$unwind": "$l"}] for i in range(50)}}]), "union": agg([{"$unionWith": {"coll": "one", "pipeline": [{"$unwind": "$l"}]}}] * 20),
        "1001 stages": agg([{"$match": {}}] * 1001), "5000 projects": agg([{"$set": {"a": 1}}] * 5000), "nested facets of stages": agg([{"$facet": {str(i): [{"$set": {"b": 1}}] * 20 for i in range(100)}}]), "deeper each stage": agg([{"$replaceRoot": {"newRoot": {"a": "$$ROOT"}}}] * 900), "lookups in lookups": agg([__import__("functools").reduce(lambda p, _: {"$lookup": {"from": "c", "pipeline": [p], "as": "x"}}, range(40), {"$match": {}})]),
        "or of ors": lambda: list(d.c.find({"$or": [{"$or": [{"a": j, "s": str(i)} for j in range(100)]} for i in range(100)]})), "in of 100000": lambda: list(d.c.find({"a": {"$in": list(range(100000, 200000))}})), "in of long strings": lambda: list(d.c.find({"a": {"$in": ["z" * 1000 + str(i) for i in range(10000)]}})), "and nested": lambda: list(d.c.find(nest(100, {"a": 1}, "$x") if 0 else __import__("functools").reduce(lambda q, _: {"$and": [q]}, range(95), {"a": 1}))), "exponential path": lambda: list(d.n.find(walk(60))), "where regex in": lambda: list(d.c.find({"s": {"$in": [bson.Regex("(a*)*b$")] * 50}})),
        "elemMatch squared": lambda: list(d.one.find({"m": {"$elemMatch": {"$elemMatch": {"$in": [bson.Regex(str(i)) for i in range(3000)]}}}})), "all": lambda: list(d.one.find({"l": {"$all": list(range(100000, 0, -1))}})), "expr per document": lambda: list(d.c.find({"$expr": {"$gt": [{"$size": {"$range": [0, 1000000]}}, 5000000]}})),
        "large push": lambda: d.one.update_one({"_id": 1}, {"$push": {"l": {"$each": list(range(300000)), "$sort": -1}}, "$set": {"z": 1}}), "backfill": lambda: d.one.update_one({"_id": 1}, {"$set": {"l.1400000": 1, "strs.1400000": 1}}), "grow by pipeline": lambda: d.one.update_one({"_id": 1}, [{"$set": {f"k{i}": "$big"}} for i in range(100)]), "many paths": lambda: d.one.update_one({"_id": 1}, {"$set": {f"p{i}.q": 1 for i in range(100000)}}), "addToSet each": lambda: d.one.update_one({"_id": 1}, {"$addToSet": {"l": {"$each": list(range(200000, 260000))}}}), "deep set": lambda: d.one.update_one({"_id": 1}, {"$set": {".".join("a" * 5000): 1}}), "deep insert": lambda: d.x.insert_one({"a": bson.raw_bson.RawBSONDocument(deep_bytes(5000))}),
        "scans in one update": lambda: d.command("update", "c", updates=[{"q": {"s": "no" + str(i)}, "u": {"$set": {"q": 1}}, "multi": True} for i in range(5000)], ordered=False), "too many writes": lambda: d.command("insert", "x", documents=[{}] * 100001), "index on all": lambda: d.k.create_index([(f"f{i}", 1) for i in range(40)]), "key explosion": lambda: (d.k.create_index("w"), d.k.insert_one({"w": ["k" * 900 + str(i) for i in range(15000)]})), "distinct large": lambda: d.one.distinct("l"), "aggregate too large": agg([{"$unwind": "$l"}, {"$group": {"_id": None, "x": {"$push": "$big"}}}]),
        "sample": agg([{"$sample": {"size": 2**62}}], "c"), "skip": agg([{"$skip": 2**62}, {"$limit": 2**62}], "c"), "dates": expr({"$dateToString": {"date": {"$toDate": 2**62}, "format": "%Y" * 10000}}), "time zones": expr({"$map": {"input": {"$range": [0, 20000]}, "as": "i", "in": {"$dateToString": {"date": {"$toDate": 0}, "timezone": {"$concat": ["Europe", {"$reduce": {"input": {"$range": [0, "$$i"]}, "initialValue": "/", "in": {"$concat": ["$$value", "/"]}}}, "Paris"]}, "onNull": 1}}}}),
        "pow": expr({"$pow": [10, 1e308]}), "deep nested documents": lambda: list(d.one.find({"q": nest(150)})), "comment": lambda: list(d.one.find({}, comment="x" * 5_000_000).limit(1)), "projection": lambda: list(d.one.find({}, {f"a{i}.b": 1 for i in range(100000)})), "let": lambda: list(d.one.find({"$expr": __import__("functools").reduce(lambda q, i: {"$let": {"vars": {f"v{i}": q}, "in": {"$add": [f"$$v{i}", f"$$v{i}"]}}}, range(28), 1)})), "let many": expr({"$let": {"vars": {f"v{i}": "$big" for i in range(5000)}, "in": 1}}),
    }
    if kinds: A = kinds(d)
    n = []
    for _ in range(90): n = [n, n] if len(bson.encode({"a": n})) < 100_000 else [n]
    d.n.insert_one({"0": n})
    lat, stop, peak = [], [False], [0]
    c2 = client("root", "pw")
    def canary():
        k = 0
        while not stop[0]:
            k += 1; t = time.time()
            try: c2.can.x.replace_one({"_id": k % 10}, {"v": k}, upsert=True); assert c2.can.x.find_one({"_id": k % 10})["v"] == k
            except Exception as e: check(False, f"canary: {e!r}"); return
            lat.append((time.time() - t, now[0])); peak[0] = max(peak[0], server.rss()); time.sleep(.003)
    now = [""]; th = threading.Thread(target=canary); th.start()
    for name, f in A.items():
        now[0] = name; t = time.time()
        try: res = with_limit(f, 8)
        except OperationFailure as e: res = f"{e.code} {str(e)[:70]}"
        except Exception as e: res = f"{type(e).__name__} {str(e)[:90]}"
        took = time.time() - t
        check(took < 20, f"{name} took {took:.1f} s"); check(not str(res).startswith(("AutoReconnect", "ConnectionFailure", "8 ", "1 ")), f"{name}: {res}")
        if os.environ.get("SHOW"): print(f"{name:26} {took:6.2f} s  {peak[0]} MB  {str(res)[:110]}", flush=True)
    now[0] = "crowd"
    # the same all at once
    L = list(A.values()); random.Random(3).shuffle(L); left = L * 2
    def some():
        while left:
            try: with_limit(left.pop(), 5)
            except Exception: pass
    ths = [threading.Thread(target=some) for _ in range(24)]; [x.start() for x in ths]; [x.join() for x in ths]
    stop[0] = True; th.join(); w = sorted(lat, reverse=True)
    print(f"{'script' if kinds else 'heavy'}: {len(A)} kinds; another client did {len(lat)} writes and reads meanwhile, slowest {w[0][0]*1000:.0f} ms ({w[0][1]}), 99% under {w[len(w)//100][0]*1000:.0f} ms; memory at most {peak[0]} MB, {server.rss()} MB after")
    check(w[len(w) // 100][0] < .1 and w[0][0] < 3, "others wait too long"); t = time.time(); busy = lambda: [o for o in c.admin.command("currentOp")["inprog"] if "currentOp" not in str(o.get("command"))]
    while (ops := busy()) and time.time() - t < 15: time.sleep(.2)
    check(not ops, f"still running: {[str(o['command'])[:80] for o in ops]}"); check(d.command("validate", "c")["valid"] and d.command("validate", "one")["valid"] and d.command("validate", "p" if kinds else "k")["valid"], "damaged collections")
def deep_bytes(n):
    b = b"\5\0\0\0\0"
    for _ in range(n): b = struct.pack("<i", len(b) + 8) + b"\3a\0" + b + b"\0"
    return b
def with_limit(f, s):
    with pymongo.timeout(s): return f()

# ---- too many clients ----

def crowd():
    """The server was started with a limit of 300 open files."""
    a = client(); a.t.c.insert_one({"a": 1}); a.close()
    s = []; refused = 0
    for i in range(1000):
        try: x = raw(); x.settimeout(.02); s.append(x)
        except OSError: refused += 1
    ok = 0
    for x in s:
        x.settimeout(5)
        try: ok += ask(x, {"ping": 1, "$db": "admin"})["ok"] == 1
        except (OSError, TypeError): pass
    check(200 < ok < 260, f"{ok} of 1000 clients served"); cpu = sum(map(int, open(f"/proc/{server.p.pid}/stat").read().split()[13:15])); time.sleep(1); cpu = sum(map(int, open(f"/proc/{server.p.pid}/stat").read().split()[13:15])) - cpu; check(cpu < 20, f"busy while full: {cpu}%")
    y = next(x for x in s if works(x)); r = ask(y, {"insert": "c", "documents": [{"b": "x" * 1_000_000} for _ in range(40)], "$db": "t"}); check(r["ok"] == 1 and "writeErrors" not in r, f"writing with all connections taken: {str(r)[:300]}")
    [x.close() for x in s]; time.sleep(.5); check(client().t.c.count_documents({}) == 41, "back to normal")
def works(x):
    try: return ask(x, {"ping": 1, "$db": "admin"})["ok"] == 1
    except Exception: return False

# ---- clients that leave ----

def leave():
    c = client(); c.t.c.insert_many([{"_id": i, "a": i} for i in range(20000)])
    # each document has to go through all others: their sum can't be looked up
    slow = {"aggregate": "c", "pipeline": [{"$lookup": {"from": "c", "let": {"b": "$a"}, "pipeline": [{"$match": {"$expr": {"$eq": [{"$add": ["$a", "$$b"]}, -1]}}}], "as": "x"}}, {"$count": "n"}], "cursor": {}, "$db": "t"}
    socks = [raw() for _ in range(40)]
    for s in socks: s.sendall(msg(slow))
    time.sleep(.5); busy = lambda: sum("aggregate" in str(o.get("command")) for o in c.admin.command("currentOp")["inprog"]); n = busy(); check(n >= 30, f"{n} running")
    for s in socks: s.close()
    t = time.time()
    while busy() and time.time() - t < 10: time.sleep(.1)
    check(time.time() - t < 3, f"{busy()} commands go on {time.time() - t:.1f} s after their clients left")
    # killOp and maxTimeMS end one too
    s = raw(); s.sendall(msg(slow)); time.sleep(.3); op = next(o for o in c.admin.command("currentOp")["inprog"] if "aggregate" in str(o["command"])); c.admin.command("killOp", op=op["opid"]); x = take(s); check(x["ok"] == 0 and x["code"] == 11601, x)
    t = time.time(); check(code(lambda: c.t.command({**{k: v for k, v in slow.items() if k != "$db"}, "maxTimeMS": 200})) == 50 and time.time() - t < 1, "maxTimeMS")
    check(c.t.c.count_documents({}) == 20000, "data")

S = {"rights": (rights, ["--auth"], None), "signin": (signin, ["--auth"], None), "wire": (wire, ["--auth"], None), "slow": (slow, ["--replyMemory", "100"], None), "heavy": (heavy, ["--auth"], None), "script": (script, ["--auth"], None), "crowd": (crowd, [], 300), "leave": (leave, [], None)}
if unknown := [w for w in wanted if w not in S]: sys.exit(f"no such section: {unknown}; there are {list(S)}")
for name, (f, flags, limit) in S.items():
    if wanted and name not in wanted: continue
    before = bad, done; t = time.time()
    server = None if other else Server(*flags, limit=limit)
    try: f()
    except Exception as e:
        import traceback; check(False, f"{name}: {e!r:.200} " + traceback.format_exc()[-400:])
    if server: server.stop()
    print(f"{name}: {done - before[1]} checks, {bad - before[0]} failed, {time.time() - t:.0f} s", flush=True)
sys.exit(bad > 0)
