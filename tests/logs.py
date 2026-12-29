#!/usr/bin/env python3
"""The log files (docs/logs.md): every error, crash and slow query must be there, no value of a document or query may be, and
`kalkidb logs` and the dashboard must give exactly the lines of the time asked for. Nothing that happens to the files may stop the server.

    cargo build && python3 tests/logs.py [target/debug/kalkidb]

It needs a debug build, which has the command crashOnPurpose, and pymongo."""
import atexit, glob, json, os, shutil, signal, subprocess, sys, tempfile, time, urllib.error, urllib.request
import bson, pymongo

exe = os.path.abspath(sys.argv[1] if len(sys.argv) > 1 else "target/debug/kalkidb")
root = tempfile.mkdtemp(prefix="kalkidb-logs-"); atexit.register(shutil.rmtree, root, True)
home = f"{root}/home"; os.mkdir(home); env = {**os.environ, "HOME": home}
SECRETS = ["hunter2", "Zed", "zed@example.com", "4111111111111111", "top secret"]
bad = 0; running = []; port = 28400
atexit.register(lambda: [s.p.kill() for s in running if s.p.poll() is None])

def check(ok, what):
    global bad
    if not ok: bad += 1; print("FAILED:", what)

class Server:
    def __init__(self, name, *options, up=True, dash=False):
        global port
        port += 2; self.port = port; self.dir = f"{root}/{name}"; self.err = open(f"{root}/err", "w+")
        self.p = subprocess.Popen([exe, "--dbpath", self.dir, "--port", str(port), "--dashboard", f"127.0.0.1:{port + 1}" if dash else "off", *options], stderr=self.err, env=env); running.append(self)
        if up:
            self.c = pymongo.MongoClient("127.0.0.1", port, directConnection=True, serverSelectionTimeoutMS=8000); self.c.admin.command("ping")
    def end(self, how=signal.SIGTERM):
        if hasattr(self, "c"): self.c.close()
        self.p.send_signal(how); return self.p.wait(20)
    def text(self): return "".join(open(f).read() for f in sorted(glob.glob(f"{self.dir}/logs/*.log")))
    def lines(self, number=None): return [l for l in map(json.loads, self.text().splitlines()) if number is None or l["id"] == number]
def fails(f):
    try: f()
    except pymongo.errors.PyMongoError as e: return e
    raise SystemExit("this should have failed")
def until(f, secs=10):
    t = time.time()
    while time.time() - t < secs:
        if r := f(): return r
        time.sleep(.05)
    return f()
def tool(*a): return subprocess.run([exe, *a], capture_output=True, text=True, env=env, cwd=root, timeout=30)

def errors():
    """Each kind of error has its line, and none of the values"""
    s = Server("errors", "--slowms", "0"); d = s.c.shop
    d.people.insert_many([{"_id": i, "name": f"Zed{i}", "mail": "zed@example.com", "card": 4111111111111111, "n": i} for i in range(3000)]); d.people.create_index("name", unique=True)
    want = {
        "insert": (11000, lambda: d.people.insert_one({"name": "Zed7"})),
        "update": (11000, lambda: d.people.update_one({"_id": 1}, {"$set": {"name": "Zed2"}})),
        "findAndModify": (11000, lambda: d.people.find_one_and_update({"_id": 1}, {"$set": {"name": "Zed2"}})),
        "find": (None, lambda: list(d.people.find({"name": {"$near2": "hunter2"}}))),
        "aggregate": (None, lambda: list(d.people.aggregate([{"$project": {"x": {"$toInt": "$name"}}}]))),
        "count": (None, lambda: d.command("count", "people", query={"$where": "throw 'top secret'"})),
        "createIndexes": (None, lambda: d.people.create_index("mail", unique=True)),
        "collMod": (26, lambda: d.command("collMod", "nothing")),
        "hunter": (59, lambda: d.command("hunter", 1)),
    }
    for _, f in want.values(): fails(f)
    fails(lambda: d.people.insert_many([{"name": "Zed7"}, {"name": "Zed8"}, {"name": "new"}], ordered=False))
    fails(lambda: d.command({"find": "people", "filter": {}, "limit": "hunter2"}))
    list(d.people.find({"mail": "zed@example.com", "$or": [{"card": 4111111111111111}, {"name": {"$regex": "Zed"}}]}).comment("top secret"))
    list(d.people.aggregate([{"$match": {"name": "Zed1"}}, {"$addFields": {"x": {"$concat": ["$name", "top secret"]}}}, {"$group": {"_id": {"$literal": "hunter2"}}}]))
    d.people.update_many({"mail": "zed@example.com"}, {"$push": {"l": {"$each": ["hunter2"]}}}); d.people.delete_many({"card": {"$in": [4111111111111111]}, "name": "Zed9"})
    s.c.admin.command("createUser", "u", pwd="hunter2", roles=["root"])
    d.create_collection("checked", validator={"a": {"$ne": "hunter2"}}, validationAction="warn"); d.checked.insert_one({"_id": "top secret", "a": "hunter2"})
    s.end()
    got = {next(iter(l["attr"]["command"])): l["attr"] for l in s.lines() if l["id"] in (70010, 70011)}
    for name, (code, _) in want.items(): check(name in got and (code is None or got[name]["errCode"] == code) and got[name]["errMsg"], f"the error of {name}: {got.get(name)}")
    check(any(l["attr"].get("failedStatements") == 2 for l in s.lines(70011)), "two statements that failed are counted")
    check(got["insert"]["ns"] == "shop.people" and got["insert"]["remote"].startswith("127.0.0.1:"), got["insert"])
    slow = [l["attr"] for l in s.lines(51803)]
    check(any(a["type"] == "query" and a.get("planSummary") == "COLLSCAN" and a["docsExamined"] >= 1 and "mail" in a["command"]["filter"] for a in slow), "a slow query has its plan and the names of its fields")
    check({"insert", "update", "remove", "command", "query"} <= {a["type"] for a in slow}, "all kinds are noted")
    check(any("would fail validation" in l["msg"] for l in s.lines()), "a document that breaks the rules is told of")
    text = s.text(); [check(w not in text, f"{w!r} is in the log: {text[max(0, text.find(w) - 300):text.find(w) + 50]}") for w in SECRETS]
    check(all(os.stat(f).st_mode & 0o077 == 0 for f in glob.glob(f"{s.dir}/logs/*")), "others can read the files")

def crashes():
    """Each way to end is told apart at the next start"""
    for how, signs in {"panic": (), "fault": ("SIGSEGV",), "deep": ("SIGSEGV",), "abort": ("SIGABRT",), "fatal": ("SIGABRT",)}.items():
        s = Server("crash-" + how); fails(lambda: s.c.shop.command({"crashOnPurpose": how, "x": "hunter2"}))
        if how == "panic":
            s.c.admin.command("ping"); s.end(); l = s.lines(70012)
            check(len(l) == 1 and "on_purpose" in l[0]["attr"]["backtrace"][0] and s.lines(70013)[0]["attr"]["ns"] == "shop.panic", f"a panic: {l}")
        else:
            check(s.p.wait(20) < 0, how); l = s.lines(70014)
            check(len(l) == 1 and l[0]["attr"]["signal"] in signs and l[0]["attr"]["command"] == "crashOnPurpose" and l[0]["attr"]["ns"] == f"shop.{how}", f"{how}: {l}")
            stack = s.lines(70015)[0]["attr"]["stack"]; named = subprocess.run(["addr2line", "-i", "-f", "-e", exe, *stack], capture_output=True, text=True).stdout
            check("on_purpose" in named or "deep" in named or not named, f"{how}: the stack leads elsewhere: {named[:300]}")
            check(how != "fatal" or s.lines(70004)[0]["msg"] == "on purpose", "why it gave up")
            t = Server("crash-" + how); t.end(); check("crashed" in t.lines(70003)[0]["attr"]["why"], f"{how}: the next start says nothing")
        check("hunter2" not in s.text(), how)
    for sig in signal.SIGSEGV, signal.SIGABRT, signal.SIGBUS:
        s = Server("sent"); check(s.end(sig) == -sig, f"signal {sig} does not end it as it should")
    s = Server("killed"); time.sleep(.3); s.end(signal.SIGKILL)
    other = Server("killed"); second = Server("killed", up=False); check(second.p.wait(20) == 1, "a second server on the same data")
    w = other.lines(70003); check(len(w) == 1 and "killed" in w[0]["attr"]["why"], f"after kill -9: {w}"); other.end()
    s = Server("killed"); s.end(); check(len(s.lines(70003)) == 1 and len(s.lines(70005)) == 1, "a good end is taken for a bad one")

def much():
    """The same again and again is counted, and the files stay within their limit"""
    s = Server("much", "--logSize", "10", "--slowms", "0"); d = s.c.shop; d.c.insert_one({"_id": 1})
    for _ in range(500): fails(lambda: d.c.insert_one({"_id": 1}))
    names = ["f" * 180 + str(i) for i in range(10)]
    t = time.time()
    for i in range(12000):
        if time.time() - t > 25: break
        d.command({"find": f"c{i % 900}", "filter": {n: i for n in names}})
    s.end(); size = sum(os.path.getsize(f) for f in glob.glob(f"{s.dir}/logs/*"))
    check(3 << 20 < size <= 11 << 20, f"{size} bytes of files, with a limit of 10 MB")
    s = Server("same"); s.c.shop.c.insert_one({"_id": 1})
    for _ in range(500): fails(lambda: s.c.shop.c.insert_one({"_id": 1}))
    s.end(); n = len(s.lines(70011)); more = sum(l["attr"]["times"] for l in s.lines(70021)); check(n == 10 and more == 490, f"{n} lines and {more} counted, of 500")

def frames():
    """An exported file has the lines of the time asked for, and what is needed to read them"""
    s = Server("frames", "--slowms", "0"); d = s.c.shop; now = lambda: time.strftime("%Y-%m-%dT%H:%M:%S", time.gmtime()) + f".{int(time.time() * 1000) % 1000:03}Z"
    fails(lambda: d.command("early", 1)); list(d.c.find({"a": 1})); time.sleep(1.5); a = now(); time.sleep(.05); fails(lambda: d.command("within", 1)); time.sleep(.05); b = now(); time.sleep(.05); fails(lambda: d.command("late", 1)); time.sleep(.3)
    r = tool("logs", "--dbpath", s.dir, "--from", a, "--to", b, "--out", "one.log"); check(r.returncode == 0 and "CommandNotFound" in r.stdout and "1 x" in r.stdout, r.stderr + r.stdout)
    l = [json.loads(x) for x in open(f"{root}/one.log")]; said = "".join(json.dumps(x) for x in l if x["id"] == 70010)
    check(l[0]["id"] == 70000 and l[1]["id"] == 70001 and "within" in said and "early" not in said and "late" not in said, said)
    r = tool("logs", "--dbpath", s.dir, "--last", "1h", "--out", "-"); check(all(w in r.stdout for w in ("early", "within", "late")) and "lines from" in r.stderr, r.stderr)
    check("Slow queries" in tool("logs", "--read", "one.log").stdout, "--read")
    for a in (["--from", "yesterday"], ["--last", "2x"], ["--last", "1h", "--from", "2026-01-01T00:00:00Z"], ["--out", "one.log"], ["--from", "2026-01-02T00:00:00Z", "--to", "2026-01-01T00:00:00Z"]):
        r = tool("logs", "--dbpath", s.dir, *a); check(r.returncode == 1 and r.stderr.startswith("kalkidb: logs"), f"{a}: {r}")
    n = len(glob.glob(f"{s.dir}/logs/*")); s.c.admin.command("logRotate"); check(len(glob.glob(f"{s.dir}/logs/*")) == n + 1, "logRotate"); s.end()

def dashboard():
    """Who may read the log can download it, and nobody else"""
    s = Server("dash", dash=True); at = f"http://127.0.0.1:{s.port + 1}"; frame = {"from": bson.datetime.datetime(2020, 1, 1), "to": bson.datetime.datetime(2100, 1, 1)}
    def ask(path, doc, cookie=""):
        r = urllib.request.Request(f"{at}{path}", bson.encode(doc), {"Content-Type": "application/bson", "Cookie": cookie})
        try:
            with urllib.request.urlopen(r) as a: return a.status, a.read(), a.headers.get("Set-Cookie", "")
        except urllib.error.HTTPError as e: return e.code, e.read(), ""
    code, text, _ = ask("/api/logs", frame); check(code == 200 and [json.loads(l)["id"] for l in text.splitlines()][:2] == [70000, 70001], (code, text[:200]))
    check(ask("/api/logs", {})[0] == 400 and ask("/api/logs", {"from": frame["to"], "to": frame["from"]})[0] == 400, "a wrong time frame")
    s.c.admin.command("createUser", "root", pwd="p", roles=["root"]); s.c.admin.command("createUser", "reader", pwd="p", roles=["readAnyDatabase"]); s.end()
    s = Server("dash", "--auth", up=False, dash=True); at = f"http://127.0.0.1:{s.port + 1}"
    def up():
        try: return ask("/api/logs", frame)
        except OSError: return None
    check((until(up) or [0])[0] == 401, "without signing in")
    for user, want in ("root", 200), ("reader", 403): c = ask("/api/signin", {"user": user, "pwd": "p"})[2].split(";")[0]; check(ask("/api/logs", frame, c)[0] == want, f"{user} should get {want}")
    s.end()

def trouble():
    """Files that can't be written, no files at all, and programs that reach no server"""
    os.makedirs(f"{root}/file"); open(f"{root}/file/logs", "w").close()
    s = Server("file"); s.c.shop.c.insert_one({}); s.err.seek(0); check("there will be no log files" in s.err.read(), "it does not say that there are none"); s.end()
    s = Server("off", "--logDir", "off"); fails(lambda: s.c.shop.command("nope", 1)); s.end(); check(not os.path.exists(f"{s.dir}/logs"), "off")
    s = Server("moved", "--logDir", f"{root}/elsewhere"); s.end(); check(glob.glob(f"{root}/elsewhere/*.log") and not os.path.exists(f"{s.dir}/logs"), "--logDir")
    s = Server("gone"); shutil.rmtree(f"{s.dir}/logs"); s.c.admin.command("ping"); fails(lambda: s.c.shop.command("nope", 1)); e = fails(lambda: s.c.admin.command("logRotate")); check(e.code == 42, e); s.c.shop.c.insert_one({}); check(s.end() == 0, "it does not end well without its files")
    if os.path.exists("/dev/full") and os.geteuid() == 0 and shutil.which("mount"):
        small = f"{root}/small"; os.mkdir(small)
        if subprocess.run(["mount", "-t", "tmpfs", "-o", "size=64k", "tmpfs", small], capture_output=True).returncode == 0:
            try:
                s = Server("full", "--logDir", small, "--slowms", "0"); t = time.time()
                for i in range(900): list(s.c.shop[f"c{i}"].find({"f" * 150: i}))
                check(time.time() - t < 20, "a full disk slows the server down"); os.remove(sorted(glob.glob(f"{small}/*"))[0]); check(s.end() == 0, "a full disk stops it")
            finally: subprocess.run(["umount", "-l", small])
    r = tool("find", "shop.c", "{\"a\": \"hunter2\"}", "--host", "127.0.0.1:1"); r2 = tool("shell", "127.0.0.1:1", "--eval", "1"); kept = open(f"{home}/.kalkidb_log").read()
    check(r.returncode and r2.returncode and '"ctx":"find"' in kept and '"ctx":"shell"' in kept and "hunter2" not in kept, f"what the tools could not do: {kept}")

for f in errors, crashes, much, frames, dashboard, trouble:
    if len(sys.argv) > 2 and f.__name__ not in sys.argv[2:]: continue
    was, t = bad, time.time(); f(); print(f"{f.__name__}: {'OK' if bad == was else 'FAILED'}, {time.time() - t:.0f} s", flush=True)
sys.exit(bad > 0)
