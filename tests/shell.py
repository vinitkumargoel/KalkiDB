#!/usr/bin/env python3
"""kalkidb shell: scripts, options, sign-in, encryption, a replica set that changes its primary, and the prompt on a terminal.
usage: shell.py <server binary> [--mongosh <command>]     needs the openssl command
With --mongosh, for example "npx mongosh", every line of cases/shell.txt is also given to mongosh, and must be answered with the same text.
The lines behind // have other words in an error, or write a date in extended JSON with its milliseconds."""
import atexit, json, os, pty, re, select, shutil, signal, socket, subprocess, sys, tempfile, time

KALKIDB = os.path.abspath(sys.argv[1])
HERE = os.path.dirname(os.path.abspath(__file__))
d = tempfile.mkdtemp(prefix="shell-")
procs, bad, checks = [], 0, 0
ENV = {**{k: v for k, v in os.environ.items() if not k.startswith("KALKIDB_") and k != "NO_COLOR"}, "HOME": d, "TERM": "xterm"}
def end():
    for p in procs: p.kill()
    for p in procs: p.wait()
    shutil.rmtree(d, ignore_errors=True)
atexit.register(end)
def free():
    s = socket.socket(); s.bind(("127.0.0.1", 0)); p = s.getsockname()[1]; s.close(); return p
def serve(*a, port=None, env={}):
    port = port or free()
    procs.append(subprocess.Popen([KALKIDB, "--dbpath", f"{d}/db{port}", "--port", str(port), "--dashboard", "off", *a], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, env={**ENV, **env}))
    for _ in range(200):
        try: socket.create_connection(("127.0.0.1", port)).close(); return port
        except OSError: time.sleep(0.05)
    sys.exit("the server did not start")
def shell(*a, stdin="", env={}):
    p = subprocess.run([KALKIDB, "shell", *map(str, a)], input=stdin, capture_output=True, text=True, env={**ENV, **env}, timeout=60)
    return p.returncode, p.stdout.rstrip("\n"), p.stderr.rstrip("\n")
def check(what, got, want):
    global bad, checks
    checks += 1
    ok = want(got) if callable(want) else got == want
    if not ok:
        bad += 1
        print(f"WRONG {what}\n  got  {got!r}\n  want {'something else' if callable(want) else repr(want)}")

port = serve("--replSet", "rs0")
at = ["--port", port, "--quiet"]
check("a set is started", shell(*at, "--eval", "rs.initiate().ok")[:2], (0, "1"))
for _ in range(100):
    if shell(*at, "--eval", "db.hello().isWritablePrimary")[1] == "true": break
    time.sleep(0.1)

# ---- programs ----
for code, want in [
    ("5; const x = 1", "5"),
    ("for (let i = 0; i < 3; i++) i * 2", "4"),
    ("if (true) { 'yes' }", "yes"),
    ("function f() { return g() } function g() { return 7 } f()", "7"),
    ("let {a, ...b} = {a: 1, c: 2}; [a, b]", "[ 1, { c: 2 } ]"),
    ("'use strict'; const q = 1; let w; class E {} [q, w, typeof E]", "[ 1, undefined, 'function' ]"),
    ("await db.none.countDocuments()", "0"),
    ("db.f.insertMany([{_id: 1}, {_id: 2}]); (async () => { const r = []; for await (const x of db.f.find()) r.push(x._id); return r })()", "[ 1, 2 ]"),
    ("db.f.find().limit(1); db.f.find({_id: 9})", ""),
    ("`${ObjectId('5f5b5c5d5e5f606162636465')} ${Long(5)} ${Decimal128('1.50')} ${UUID('00112233-4455-6677-8899-aabbccddeeff')}`", "5f5b5c5d5e5f606162636465 5 1.50 00112233-4455-6677-8899-aabbccddeeff"),
    ("print('\\x1b[31m'.length, {a: '\\x1b[31m'})", "5 { a: '\\x1B[31m' }"),
    ("printjson({a: {b: [1]}})", "{\n  a: {\n    b: [\n      1\n    ]\n  }\n}"),
    # many documents, many batches, and more than the memory for garbage
    ("for (let r = 0; r < 6; r++) db.m.insertMany(Array.from({length: 5000}, (_, i) => ({_id: r * 5000 + i, s: 'y'.repeat(200)}))); let n = 0; db.m.find().forEach(x => { n += x.s.length }); [n, db.m.countDocuments()]", "[ 6000000, 30000 ]"),
    ("(() => { try { return db.m.insertMany([{_id: 40000}, {_id: 5}, {_id: 40001}]) } catch (e) { return [e.name, e.result.insertedCount, e.result.insertedIds, e.writeErrors.length] } })()", "[ 'MongoBulkWriteError', 1, { '0': 40000 }, 1 ]"),
    ("db.m.insertMany(Array.from({length: 3}, (_, i) => ({_id: 50000 + i, s: 'z'.repeat(12000000)}))).insertedIds", "{ '0': 50000, '1': 50001, '2': 50002 }"),
    ("const s = db.getMongo().startSession(), t = s.getDatabase('test').tx; s.startTransaction(); t.insertOne({_id: 1}); const seen = [db.tx.countDocuments(), t.countDocuments()]; s.commitTransaction(); s.startTransaction(); t.deleteOne({_id: 1}); s.abortTransaction(); s.withTransaction(() => t.insertOne({_id: 2})); s.endSession(); [seen, db.tx.countDocuments()]", "[ [ 0, 1 ], 2 ]"),
    ("const w = db.w.watch(); db.w.insertOne({_id: 1}); const e = w.next(); w.close(); [e.operationType, e.documentKey]", "[ 'insert', { _id: 1 } ]"),
    (f"connect('localhost:{port}/other').getName()", "other"),
    ("db.x.y.z", "test.x.y.z"),
    ("[db.x, db]", "[ test.x, test ]"),
    ("use shop", "switched to db shop"),
    ("db.getSiblingDB('one').c.insertOne({_id: 1}); db = db.getSiblingDB('one'); show('collections')", "c"),
    ("try { sh.status() } catch (e) { e.name }", "MongoshInvalidInputError"),
]:
    check(code, shell(*at, "--eval", code), (0, want, ""))
for code, want in [
    ("db.nope()", "TypeError: db.nope is not a function"),
    ("let {", "SyntaxError: expected property name, got end of script"),
    ("throw new Error('boo')", "Error: boo"),
    ("throw 5", "Error: 5"),
    ("Promise.reject(new Error('no'))", "Error: no"),
    ("db.runCommand({nope: 1})", "MongoServerError[CommandNotFound]: no such command: 'nope'"),
    ("db.f.insertOne({_id: 1})", "MongoServerError: E11000 duplicate key error collection: test.f index: _id_ dup key: { _id: 1 }"),
    ("db.f.insertOne({s: Symbol()})", lambda r: "unable to convert" in r[2]),
    ("const a = {}; a.a = a; db.f.insertOne(a)", lambda r: "cycle" in r[2]),
    ("(function f() { f() })()", lambda r: "recursion" in r[2]),
    ("show nope", lambda r: "Use one of: dbs, collections" in r[2]),
]:
    r = shell(*at, "--eval", code)
    check(code, r, want if callable(want) else (1, "", want))
    check(f"the code of {code}", r[0], 1)

# ---- options ----
doc = "db.j.drop(); db.j.insertOne({_id: 1, l: Long(5), f: 1.5, d: new Date(0), s: 'a:b,{\"'}); "
check("--json", json.loads(shell(*at, "--json", "--eval", doc + "db.j.find()")[1]), [{"_id": {"$numberInt": "1"}, "l": {"$numberLong": "5"}, "f": {"$numberDouble": "1.5"}, "d": {"$date": {"$numberLong": "0"}}, "s": 'a:b,{"'}])
check("--json=relaxed", json.loads(shell(*at, "--json=relaxed", "--eval", doc + "db.j.findOne()")[1]), {"_id": 1, "l": 5, "f": 1.5, "d": {"$date": "1970-01-01T00:00:00.000Z"}, "s": 'a:b,{"'})
r = shell(*at, "--json=relaxed", "--eval", "db.f.insertOne({_id: 1})")
check("an error with --json", (r[0], json.loads(r[1])["code"]), (1, 11000))
check("several --eval", shell(*at, "--eval", "var a = 5; a", "--eval", "a + 1"), (0, "6", ""))
open(f"{d}/a.js", "w").write("#!/usr/bin/env kalkidb\nconst n = 3;\nfunction boom() {\n  null.x;\n}\nprint('hi', n);\nif (typeof quiet == 'undefined') boom();\n")
open(f"{d}/b.js", "w").write(f"quiet = true; load('{d}/a.js'); print(n + 1)")
check("a file that fails", shell(*at, f"{d}/a.js"), (1, "hi 3", f"TypeError: can't access property \"x\" of null\n    at {d}/a.js:4:3"))
check("a file that loads another", shell(*at, "--file", f"{d}/b.js"), (0, "hi 3\n4", ""))
check("a file that is not there", shell(*at, f"{d}/c.js")[0], 1)
check("lines from another program", shell(*at, stdin="use shop\ndb.x.insertOne({\n _id: 1 })\nnope\nvar q = 5\nfunction g(a) {\n  return a * q\n}\ng(3)\nshow collections\n"), (1, "switched to db shop\n{ acknowledged: true, insertedId: 1 }\n15\nx", "ReferenceError: nope is not defined"))
check("quit with a code", shell(*at, "--eval", "quit(3)")[0], 3)
check("an unknown option", shell("--nope")[0], 1)
check("no server", (lambda r: (r[0], "refused" in r[2]))(shell("--port", free(), "--eval", "1")), (1, True))
check("the help", shell("--help")[1].startswith("kalkidb shell"), True)
p = subprocess.run(f"{KALKIDB} shell --port {port} --quiet --eval 'for (;;) print(1)' | head -1", shell=True, capture_output=True, text=True, timeout=20)
check("the reader leaves", (p.stdout, p.stderr), ("1\n", ""))

# ---- who may come in ----
users = serve(env={"KALKIDB_ROOT_USERNAME": "admin", "KALKIDB_ROOT_PASSWORD": "p@ss,w=:%"})
u = ["--port", users, "--quiet"]
me = ["--eval", "db.runCommand({connectionStatus: 1}).authInfo.authenticatedUsers.map(u => u.user)"]
check("nobody", shell(*u, "--eval", "show dbs")[0], 1)
check("a password in the environment", shell(*u, "shop", "-u", "admin", *me, env={"KALKIDB_PASSWORD": "p@ss,w=:%"}), (0, "[ 'admin' ]", ""))
open(f"{d}/pw", "w").write("p@ss,w=:%\n")
for m in "SCRAM-SHA-1", "SCRAM-SHA-256":
    check(m, shell(*u, "-u", "admin", "--passwordFile", f"{d}/pw", "--authenticationMechanism", m, *me), (0, "[ 'admin' ]", ""))
check("an address", shell(f"mongodb://admin:p%40ss%2Cw%3D%3A%25@localhost:{users}/shop?authSource=admin", "--eval", "db"), (0, "shop", ""))
check("the address in the environment", shell("--eval", "db", env={"KALKIDB_URI": f"mongodb://admin:p%40ss%2Cw%3D%3A%25@localhost:{users}/?w=majority"}), (0, "test", ""))
check("a wrong password", (lambda r: (r[0], "sign-in failed" in r[2]))(shell(*u, "-u", "admin", "-p", "x", "--eval", "1")), (1, True))
check("no password and no terminal", (lambda r: (r[0], "KALKIDB_PASSWORD" in r[2]))(shell(*u, "-u", "admin", "--eval", "1")), (1, True))
check("a user with a comma", shell(*u, "-u", "admin", "--passwordFile", f"{d}/pw", "--eval", "db.createUser({user: 'a,b=c', pwd: 'x', roles: ['read']}); db.auth('a,b=c', 'x').ok; db.runCommand({connectionStatus: 1}).authInfo.authenticatedUsers.length > 0"), (0, "true", ""))

# ---- encryption ----
def ssl(*a): subprocess.run(["openssl", *a], check=True, capture_output=True, cwd=d)
ssl("req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "30", "-keyout", "ca.key", "-out", "ca.pem", "-subj", "/CN=ca", "-addext", "keyUsage=critical,keyCertSign")
for n, subject, names in ("server", "/O=Srv/CN=localhost", "localhost"), ("client", "/O=People/CN=ann", "ann"):
    ssl("req", "-newkey", "rsa:2048", "-nodes", "-keyout", f"{n}.key", "-out", f"{n}.csr", "-subj", subject)
    open(f"{d}/ext", "w").write(f"extendedKeyUsage=serverAuth,clientAuth\nsubjectAltName=DNS:{names}")
    ssl("x509", "-req", "-in", f"{n}.csr", "-CA", "ca.pem", "-CAkey", "ca.key", "-CAcreateserial", "-days", "30", "-extfile", "ext", "-out", f"{n}.crt")
    open(f"{d}/{n}.pem", "w").write(open(f"{d}/{n}.crt").read() + open(f"{d}/{n}.key").read())
tls = serve("--tlsMode", "requireTLS", "--tlsCertificateKeyFile", f"{d}/server.pem", "--tlsCAFile", f"{d}/ca.pem", "--tlsAllowConnectionsWithoutCertificates", env={"KALKIDB_ROOT_USERNAME": "admin", "KALKIDB_ROOT_PASSWORD": "pw"})
t = ["--quiet", "-u", "admin", "-p", "pw"]
check("with TLS", shell(*t, "--port", tls, "--tlsCAFile", f"{d}/ca.pem", "--eval", "db.getSiblingDB('$external').createUser({user: 'CN=ann,O=People', roles: [{role: 'root', db: 'admin'}]}).ok"), (0, "1", ""))
check("a certificate signs in", shell("--quiet", "--port", tls, "--tlsCAFile", f"{d}/ca.pem", "--tlsCertificateKeyFile", f"{d}/client.pem", "--authenticationMechanism", "MONGODB-X509", *me), (0, "[ 'CN=ann,O=People' ]", ""))
check("without TLS", (lambda r: (r[0], "--tls is needed" in r[2]))(shell(*t, "--port", tls, "--eval", "1")), (1, True))
check("an authority nobody knows", shell(*t, "--port", tls, "--tls", "--eval", "1")[0], 1)
check("another host name", shell(*t, f"127.0.0.1:{tls}", "--tlsCAFile", f"{d}/ca.pem", "--eval", "1")[0], 1)
check("another host name is allowed", shell(*t, f"127.0.0.1:{tls}", "--tlsCAFile", f"{d}/ca.pem", "--tlsAllowInvalidHostnames", "--eval", "1"), (0, "1", ""))

# ---- a set of three ----
three = [serve("--replSet", "three") for _ in range(3)]
hosts = [f"localhost:{p}" for p in three]
shell("--port", three[0], "--eval", f"rs.initiate({{_id: 'three', members: {json.dumps([{'_id': i, 'host': h} for i, h in enumerate(hosts)])}}})")
where = f"mongodb://{hosts[2]},{hosts[1]}/?replicaSet=three"
go = "const first = db.hello().me; db.s.insertOne({_id: 1}, {writeConcern: {w: 3}}); try { db.adminCommand({replSetStepDown: 20, force: true}) } catch {} for (let i = 0; i < 100; i++) { try { db.s.insertOne({_id: 2}); break } catch (e) { if (e.code == 11000) break; sleep(200) } } print(db.hello().me != first, db.s.countDocuments())"
check("it follows the primary", shell(where, "--quiet", "--eval", go), (0, "true 2", ""))
second = "for (const h of %s) { const m = new Mongo('mongodb://' + h), i = m.getDB('test').hello(); if (i.secondary) { let n = -1; for (let k = 0; k < 50 && n < 2; k++) { n = m.getDB('test').s.find().itcount(); sleep(100) } print(n); break } }" % json.dumps(hosts)
check("a secondary answers when it is asked for by name", shell("--port", port, "--quiet", "--eval", second), (0, "2", ""))
check("the wrong set", shell(f"mongodb://{hosts[0]}/?replicaSet=other&serverSelectionTimeoutMS=500", "--eval", "1")[0], 1)

# ---- the prompt ----
class Terminal:
    def __init__(self, *a):
        self.pid, self.fd = pty.fork()
        if self.pid == 0: os.execve(KALKIDB, [KALKIDB, "shell", *map(str, a)], ENV)
        self.seen = ""
    def until(self, want, secs=15):
        end = time.time() + secs
        while want not in self.text():
            if time.time() > end: raise AssertionError(f"{want!r} did not come: {self.text()[-600:]!r}")
            if select.select([self.fd], [], [], 0.1)[0]:
                try: self.seen += os.read(self.fd, 65536).decode()
                except OSError: raise AssertionError(f"the shell ended: {self.text()[-600:]!r}")
        t = self.text(); at = t.index(want) + len(want); self.seen = t[at:]; return t[:at]
    def text(self): return re.sub(r"\x1b\[[?\d;]*[A-Za-z]", "", self.seen)
    def keys(self, s): self.seen = ""; os.write(self.fd, s.encode())
    def do(self, line, want): self.keys(line + "\r"); return self.until(want)
def attempt(what, f):
    global bad, checks
    checks += 1
    try: f()
    except AssertionError as e: bad += 1; print(f"WRONG {what}: {e}")
def talk():
    t = Terminal("--port", port)
    t.until("rs0 [primary] test> ")
    t.do("use shop", "rs0 [primary] shop> ")
    t.do("db.pages.insertMany([...Array(45).keys()].map(i => ({_id: i})))", "'44': 44")
    t.do("db.pages.find().sort({_id: 1})", 'Type "it" for more')
    assert "_id: 39" in t.do("it", 'Type "it" for more')
    t.do("it", "_id: 44")
    t.do("it", "no cursor")
    # over several lines
    t.do("function twice(x) {", "... "); t.do("return x * 2", "... "); t.do("}", "shop> "); t.do("twice(21)", "42")
    # Ctrl-C drops a line, and ends what runs, but not the shell
    t.keys("db.nope(\r"); t.until("... "); t.keys("\x03"); t.until("shop> ")
    t.keys("let n = 0; while (true) n++\r"); time.sleep(0.5); t.keys("\x03"); t.until("Stopped."); t.do("n > 0", "true")
    t.keys("db.pages.find({$where: 'sleep(1000) || true'}).toArray()\r"); time.sleep(0.5); t.keys("\x03"); t.until("Stopped."); t.do("db.pages.countDocuments()", "45")
    t.keys("sleep(60000)\r"); time.sleep(0.3); t.keys("\x03"); t.until("Stopped.")
    # Tab
    t.until("shop> "); t.keys("db.pa\t"); t.until("db.pages"); t.keys(".findOneAndD\t"); t.until("findOneAndDelete"); t.keys("\x15")
    t.keys("db.pages.find().so\t"); t.until("sort"); t.keys("\x15")
    t.keys("show coll\t"); t.until("collections"); t.keys("\r"); t.until("pages")
    t.keys("db.pages.count\t\t"); assert "countDocuments" in t.until("countDocuments"); t.keys("\x15")
    # history, and what stays out of its file
    t.do("6 * 7", "42"); t.keys("\x1b[A\r"); t.until("42")
    t.do("db.x.drop() // pwd: 'geheim'", "shop> ")
    t.do("prompt = () => 'mine ' + db + ': '", "mine shop: ")
    t.keys("\x04"); _, s = os.waitpid(t.pid, 0); assert os.waitstatus_to_exitcode(s) == 0
    h = f"{d}/.kalkidb_history"
    lines = open(h).read()
    assert "6 * 7" in lines and "geheim" not in lines, lines
    assert os.stat(h).st_mode & 0o77 == 0
attempt("the prompt", talk)
def asked():
    t = Terminal("--port", users, "-u", "admin", "-p", "--quiet")
    t.until("Password for admin: "); t.keys("p@ss,w=:%\r")
    assert "p@ss" not in t.until("test> ")
    t.keys("exit\r"); assert os.waitstatus_to_exitcode(os.waitpid(t.pid, 0)[1]) == 0
attempt("a password that is asked for", asked)
def comes_back():
    p = serve()
    t = Terminal("--port", p, "--quiet"); t.until("test> "); t.do("db.k.insertOne({_id: 1})", "acknowledged")
    procs[-1].terminate(); procs[-1].wait()
    t.do("db.k.find()", "MongoNetworkError"); serve(port=p); t.do("db.k.find()", "[ { _id: 1 } ]")
    os.kill(t.pid, signal.SIGKILL); os.waitpid(t.pid, 0)
attempt("a server that comes back", comes_back)

# ---- beside mongosh ----
if "--mongosh" in sys.argv:
    cases = [l for l in open(f"{HERE}/cases/shell.txt").read().split("\n") if l and not l.startswith("//")]
    out = ['db = db.getSiblingDB("cmp");']
    for i, c in enumerate(cases):
        c = f"({c})" if c.startswith("{") else c
        out.append(f'print("### {i}"); try {{ let r = {c}; if (r && typeof r.toArray == "function") r = r.toArray(); if (r === null || r === undefined) print(String(r)); else print(r) }} catch (e) {{ print(e.name + ": " + e.message) }}')
    open(f"{d}/cases.js", "w").write("\n".join(out))
    def answers(cmd):
        p = subprocess.run([*cmd, "--quiet", "--port", str(port), "--file", f"{d}/cases.js"], capture_output=True, text=True)
        # what differs from one run to the next, or on purpose
        t = re.sub(r"DeprecationWarning: .*\n", "", p.stdout)
        t = re.sub(r"\{\n  ([^{}]*),\n  '\$clusterTime': \{[\s\S]*?\n  \},\n  operationTime: .*\n\}", lambda m: "{ " + m[1].replace(",\n ", ",") + " }", t)
        return {int(x.split("\n", 1)[0]): x.split("\n", 1)[1].rstrip("\n") for x in t.split("### ")[1:]}
    ours, theirs = answers([KALKIDB, "shell"]), answers(sys.argv[sys.argv.index("--mongosh") + 1].split())
    for i, c in enumerate(cases): check(c, ours.get(i), theirs.get(i))
print(f"{checks} checks, {bad} wrong")
sys.exit(bad > 0)
