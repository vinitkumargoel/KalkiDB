#!/usr/bin/env python3
"""Attacks the dashboard's web server: who gets in, who may do what, requests from other websites, broken requests, floods.
usage: dashboard.py [--show] [--binary target/release/kalkidb] [--seconds 10] [--seed 1]

Prints one JSON object per check and exits with 1 if one fails. tests/programs/dashboard.mjs tries the pages themselves in a browser."""
import argparse
import concurrent.futures
import http.client
import json
import os
import random
import re
import signal
import socket
import ssl
import statistics
import subprocess
import sys
import tempfile
import time
import traceback
import zlib

import bson

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, os.path.join(HERE, "../harness"))
import servers
from common.wire import Wire

PW = "correct horse battery"
ROOT = {"createUser": "boss", "pwd": PW, "roles": ["root"], "$db": "admin"}
FILES = ["/", "/logo.svg", "/icon.svg", "/down.svg", "/geist.woff2", "/geist-mono.woff2",
         "/app.css", "/parts.css", "/charts.css", "/overview.css", "/metrics.css", "/logs.css", "/databases.css", "/explorer.css", "/conditions.css", "/stageforms.css", "/pipeline.css", "/docsearch.css", "/queries.css", "/buckets.css", "/browser.css", "/access.css", "/reach.css", "/system.css", "/connections.css", "/search.css", "/connect.css",
         "/bson.js", "/ui.js", "/shell.js", "/parts.js", "/upload.js", "/file.js", "/files.js", "/storage.js", "/bucket.js", "/rules.js", "/charts.js", "/overview.js", "/metrics.js", "/logs.js", "/databases.js", "/explorer.js", "/conditions.js", "/stageforms.js", "/pipeline.js", "/docsearch.js", "/queries.js", "/buckets.js", "/browser.js", "/access.js", "/reach.js", "/server.js", "/connections.js", "/search.js", "/connect.js", "/app.js"]
TESTS = []


def test(f):
    TESTS.append(f)
    return f


class Web:
    """A browser that does as it is told."""
    def __init__(self, port, host=None, tls=None):
        self.port, self.host, self.tls, self.cookie = port, host or f"localhost:{port}", tls, None

    def send(self, path, body=None, headers=None, method=None):
        """Status, headers and content of the answer. A header that is None is left out."""
        link = http.client.HTTPSConnection("localhost", self.port, timeout=30, context=self.tls) if self.tls else http.client.HTTPConnection("127.0.0.1", self.port, timeout=30)
        all = {"Host": self.host, "Cookie": self.cookie}
        if body is not None:
            all |= {"Content-Type": "application/bson", "Origin": f"http{'s' if self.tls else ''}://{self.host}", "Sec-Fetch-Site": "same-origin"}
        all |= headers or {}
        link.request(method or ("GET" if body is None else "POST"), path, body, {k: v for k, v in all.items() if v is not None})
        r = link.getresponse()
        content = r.read()
        link.close()
        if r.getheader("Set-Cookie"):
            self.cookie = r.getheader("Set-Cookie").split(";")[0]
        return r.status, r.headers, content

    def ask(self, path, doc=None, headers=None):
        """The answer as a document, or the status if there is none."""
        status, _, content = self.send("/api/" + path, bson.encode(doc or {}), headers)
        return bson.decode(content) if status == 200 else status

    def run(self, command, db="admin", path="command"):
        r = self.ask(path, {**command, "$db": db})
        return r if isinstance(r, int) else r.get("code", "ok")

    def sign_in(self, user="boss", pwd=PW, **more):
        r = self.ask("signin", {"user": user, "pwd": pwd, **more})
        return r if isinstance(r, int) else "ok"


class Bench:
    def __init__(self, binary, seconds, seed):
        self.binary, self.lab, self.seconds, self.seed = binary, servers.Lab(binary), seconds, seed

    def start(self, *options, env=None, user=True):
        """A server and the port of its dashboard. `user`: it has one already."""
        port = servers.free_port()
        cmd = [self.binary, "--dbpath", "{data}", "--port", "{port}", *(options if "--dashboard" in options else ["--dashboard", f"127.0.0.1:{port}", *options])]
        s = self.lab.add("ours", ["/usr/bin/env", *[f"{k}={v}" for k, v in (env or {}).items()], *cmd])
        for _ in range(200):   # it opens the dashboard last
            if "dashboard" in s.log(50):
                break
            time.sleep(.01)
        if "--auth" in options and user:
            assert Wire(s.port).run(ROOT)["ok"] == 1
        return s, port

    def refuses(self, *options, env=None):
        """What the server says when it doesn't start with these options."""
        with tempfile.TemporaryDirectory() as d:
            p = subprocess.run([self.binary, "--dbpath", d, "--port", str(servers.free_port()), *options], capture_output=True, text=True, timeout=20, env={**os.environ, **(env or {})})
            return p.stderr.strip().splitlines()[-1] if p.returncode == 1 else None


def same(got, want):
    assert got == want, f"{got!r}, not {want!r}"


# ---- who gets in ----

@test
def without_users_only_this_machine(b):
    s, port = b.start()
    w = Web(port)
    same(w.ask("state")["auth"], False)
    same(w.run({"ping": 1}), "ok")
    for host in ("evil.example", f"evil.example:{port}", "127.0.0.1.nip.io", "localhost.evil.example", "10.0.0.1", "0.0.0.0", "[::2]"):
        same((host, w.send("/", headers={"Host": host})[0], Web(port, host).run({"ping": 1})), (host, 403, 403))
    for name in ("X-Forwarded-For", "Forwarded", "X-Real-IP", "Via"):
        same((name, w.send("/", headers={name: "for=1.2.3.4"})[0]), (name, 403))
    for host in ("localhost", "127.0.0.1:1", f"[::1]:{port}", "LocalHost"):
        same((host, Web(port, host).run({"ping": 1})), (host, "ok"))


@test
def other_websites(b):
    s, port = b.start("--auth")
    w = Web(port)
    same(w.sign_in(), "ok")
    ping = bson.encode({"ping": 1, "$db": "admin"})
    for h in ({"Origin": "https://evil.example"}, {"Origin": "null"}, {"Origin": f"http://localhost:{port + 1}"}, {"Origin": ""}, {"Sec-Fetch-Site": "cross-site"}, {"Sec-Fetch-Site": "same-site"},
              {"Content-Type": "text/plain"}, {"Content-Type": "application/x-www-form-urlencoded"}, {"Content-Type": "multipart/form-data"}, {"Content-Type": None}):
        for path in ("command", "signin", "signout", "state", "first"):
            same((h, path, w.send("/api/" + path, ping, h)[0]), (h, path, 403))
    same(w.send("/api/command", ping, {"Origin": None, "Sec-Fetch-Site": None})[0], 200)   # a script, which has the cookie
    same(w.send("/api/command")[0], 404)
    same(w.send("/api/command", b"", method="OPTIONS")[0], 400)   # so no browser learns that it might


@test
def pages_are_safe_to_open(b):
    s, port = b.start()
    w = Web(port)
    for f in FILES:
        status, h, content = w.send(f)
        same((f, status), (f, 200))
        for k, v in {"X-Content-Type-Options": "nosniff", "X-Frame-Options": "DENY", "Referrer-Policy": "no-referrer", "Cache-Control": "no-cache"}.items():
            same((f, h[k]), (f, v))
        policy = h["Content-Security-Policy"]
        assert "default-src 'none'" in policy and "unsafe" not in policy and "http" not in policy and "frame-ancestors 'none'" in policy, policy
        same((f, w.send(f, headers={"If-None-Match": h["ETag"]})[0]), (f, 304))
        text = zlib.decompress(content).decode() if h["Content-Encoding"] else ""
        links = set(re.findall(r"https?://[^\s\"'`)<]+", text)) - {"http://www.w3.org/2000/svg", "http://www.w3.org/1999/xlink"}
        same((f, links), (f, set()))
    for path in ("/../Cargo.toml", "/%2e%2e/x", "/packed/app.js.z", "/app.js/", "//app.js", "/api", "/index.html"):
        same((path, w.send(path)[0]), (path, 404))


@test
def signing_in(b):
    s, port = b.start("--auth")
    db = Wire(s.port, ("boss", PW))
    db.run({"createUser": "old", "pwd": PW, "roles": ["read"], "mechanisms": ["SCRAM-SHA-1"], "$db": "admin"})
    db.run({"createUser": "elsewhere", "pwd": PW, "roles": [], "$db": "shop"})
    db.run({"createUser": "far", "pwd": PW, "roles": [], "authenticationRestrictions": [{"clientSource": ["10.0.0.0/8"]}], "$db": "admin"})
    w = Web(port)
    for path in ("command", "look", "now", "past", "slow", "limit", "signout", "nothing"):
        same((path, w.ask(path)), (path, 401))
    same(set(w.ask("state")), {"auth", "first"})   # strangers learn no more
    for who in (("boss", "wrong"), ("boss", ""), ("", ""), ("nobody", PW)):
        same((who, Web(port).sign_in(*who)), (who, 403))
    same(Web(port).sign_in(), "ok")   # and that ends the count
    for who in (("far", PW), ("elsewhere", PW), ("__system", PW), ("boss\0", PW)):
        same((who, Web(port).sign_in(*who)), (who, 403))
    same(Web(port).sign_in("old"), "ok")
    same(Web(port).sign_in("elsewhere", db="shop"), "ok")
    status, h, _ = w.send("/api/signin", bson.encode({"user": "boss", "pwd": PW}))
    cookie = h["Set-Cookie"]
    assert re.fullmatch(rf"kalkidb_{port}=[0-9a-f]{{64}}; Path=/; Max-Age=43200; HttpOnly; SameSite=Strict", cookie), cookie
    same(w.run({"ping": 1}), "ok")
    token = w.cookie
    for bad in (token[:-1], token + "0", token[:-1] + ("0" if token[-1] != "0" else "1"), token.upper(), token.split("=")[0] + "=", "x" + token, token.replace("=", "=" * 2)):
        w.cookie = bad
        same((bad, w.run({"ping": 1})), (bad, 401))
    w.cookie = f"a=b; {token}; c=d"
    same(w.run({"ping": 1}), "ok")
    w.ask("signout")
    w.cookie = token
    same(w.run({"ping": 1}), 401)


@test
def cookies_of_others(b):
    """Without TLS another server on the machine can put cookies of our name before ours."""
    s, port = b.start("--auth")
    Wire(s.port, ("boss", PW)).run({"createUser": "guest", "pwd": PW, "roles": [], "$db": "admin"})
    w, other = Web(port), Web(port)
    same((w.sign_in(), other.sign_in("guest")), ("ok", "ok"))
    mine, theirs = w.cookie, other.cookie
    name = mine.split("=")[0]
    w.cookie = "; ".join([f"{name}={i:064x}" for i in range(60)] + [f"{name}=nonsense", mine])
    same(w.run({"ping": 1}), "ok")   # what belongs to nobody is passed over
    w.cookie = f"{theirs}; {mine}"
    same(w.run({"ping": 1}), 401)    # two users, and nobody says which one is meant
    who = lambda user: w.run({"connectionStatus": 1}, path=f"command?as=admin.{user}")
    same((who("boss"), who("guest"), who("nobody")), ("ok", "ok", 401))
    r = w.ask("command?as=admin.boss", {"connectionStatus": 1, "$db": "admin"})
    same(r["authInfo"]["authenticatedUsers"][0]["user"], "boss")
    same([c for c in ("/api/command", "/api/files", "/api/console") if f"Path={c};" not in str(w.send("/api/signin", bson.encode({"user": "boss", "pwd": PW}))[1])], [])


@test
def a_sign_in_ends_with_its_user(b):
    s, port = b.start("--auth")
    db = Wire(s.port, ("boss", PW))
    make = {"createUser": "guest", "pwd": PW, "roles": [{"role": "read", "db": "shop"}], "$db": "admin"}
    db.run(make)
    w = Web(port)
    same(w.sign_in("guest"), "ok")
    same(w.run({"find": "c"}, "shop"), "ok")
    db.run({"updateUser": "guest", "roles": [], "$db": "admin"})   # counts at once
    same(w.run({"find": "c"}, "shop"), 13)
    db.run({"updateUser": "guest", "pwd": PW + "!", "$db": "admin"})
    same(w.run({"ping": 1}), 401)
    same(w.sign_in("guest", PW + "!"), "ok")
    db.run({"dropUser": "guest", "$db": "admin"})
    db.run(make)   # another user, if of the same name
    same(w.run({"ping": 1}), 401)
    same(w.sign_in("guest"), "ok")
    s.restart("clean")
    same(w.run({"ping": 1}), 401)


@test
def guessing_passwords(b):
    s, port = b.start("--auth")
    w = Web(port)
    # 40 at once: only five may be looked at
    with concurrent.futures.ThreadPoolExecutor(20) as pool:
        all = list(pool.map(lambda i: Web(port).sign_in("boss", f"guess {i}"), range(40)))
    same((all.count(403), all.count(429)), (5, 35))
    start = time.time()
    same(w.sign_in(), 429)   # the right one has to wait too
    same(w.sign_in("another"), 403)   # nobody else has to
    status, h, text = w.send("/api/signin", bson.encode({"user": "boss", "pwd": PW}))
    assert 50 <= int(h["Retry-After"]) <= 60, h["Retry-After"]
    assert Wire(s.port, ("boss", PW))   # drivers are not affected
    while w.sign_in() == 429:
        time.sleep(1)
    assert 55 < time.time() - start < 65, time.time() - start


@test
def names_cannot_be_tried_out(b):
    s, port = b.start("--auth")
    took = {"boss": [], "nobody": []}
    for i in range(24):
        for name, all in took.items():
            t = time.perf_counter()
            same(Web(port).sign_in(name if name == "boss" else f"nobody{i}", "wrong"), 403)   # (five for each name, and thirty in all)
            all.append(time.perf_counter() - t)
        if i % 2:
            same(Web(port).sign_in(), "ok")   # ends the count
    a, c = (statistics.median(x) for x in took.values())
    assert abs(a - c) < 0.25 * max(a, c), f"{a * 1000:.2f} ms for a user, {c * 1000:.2f} ms for none"


@test
def the_first_user(b):
    s, port = b.start("--auth", user=False)
    w = Web(port)
    same(w.ask("state"), {"auth": True, "first": True})
    same(w.run(ROOT), 401)   # not that way
    same(Web(port, "evil.example").ask("first", {"user": "x", "pwd": PW}), 403)
    same(w.ask("first", {"user": "x", "pwd": PW}, {"X-Forwarded-For": "1.2.3.4"}), 403)
    same(Web(port, "evil.example").ask("state")["first"], False)
    for bad in ({}, {"user": "x"}, {"pwd": PW}, {"user": "", "pwd": PW}):
        same((bad, w.ask("first", bad)), (bad, 400))
    with concurrent.futures.ThreadPoolExecutor(10) as pool:
        all = list(pool.map(lambda i: Web(port).ask("first", {"user": f"u{i}", "pwd": PW}), range(10)))
    same(len([r for r in all if isinstance(r, dict)]), 1)
    same(w.ask("state"), {"auth": True, "first": False})
    winner = next(f"u{i}" for i, r in enumerate(all) if isinstance(r, dict))
    same(w.sign_in(winner), "ok")
    same([u["user"] for u in w.ask("command", {"usersInfo": 1, "$db": "admin"})["users"]], [winner])
    closed, port = b.start("--auth", "--setParameter", "enableLocalhostAuthBypass=false", user=False)
    same(Web(port).ask("first", {"user": "x", "pwd": PW}), 403)


@test
def a_user_from_the_environment(b):
    env = {"KALKIDB_ROOT_USERNAME": "admin", "KALKIDB_ROOT_PASSWORD": PW}
    s, port = b.start(env=env)
    w = Web(port)
    same(w.ask("state"), {"auth": True, "first": False})
    same(w.sign_in("admin"), "ok")
    same(Wire(s.port).run({"find": "c", "$db": "shop"})["code"], 13)
    Wire(s.port, ("admin", PW)).run({"updateUser": "admin", "pwd": "changed", "$db": "admin"})
    s.restart("clean")   # the user stays as they are by now
    same((Web(port).sign_in("admin"), Web(port).sign_in("admin", "changed")), (403, "ok"))
    assert PW not in s.log(1000)
    with tempfile.NamedTemporaryFile("w", suffix=".txt") as f:
        f.write(PW + "\n")
        f.flush()
        s, port = b.start(env={"KALKIDB_ROOT_USERNAME": "admin", "KALKIDB_ROOT_PASSWORD_FILE": f.name})
        same(Web(port).sign_in("admin"), "ok")
    assert "together" in b.refuses(env={"KALKIDB_ROOT_USERNAME": "admin"})
    assert "KALKIDB_ROOT_PASSWORD_FILE" in b.refuses(env={"KALKIDB_ROOT_USERNAME": "admin", "KALKIDB_ROOT_PASSWORD_FILE": "/no/such/file"})


@test
def where_it_listens(b):
    s, port = b.start("--dashboard", "off")
    assert "dashboard on" not in s.log(50)
    assert "without --auth" in b.refuses("--dashboard", "0.0.0.0:0")
    for bad in ("nonsense", "127.0.0.1", "127.0.0.1:99999"):
        assert "--dashboard" in b.refuses("--dashboard", bad), bad
    with socket.create_server(("127.0.0.1", 0)) as taken:
        port = taken.getsockname()[1]
        assert "in use" in b.refuses("--dashboard", f"127.0.0.1:{port}")   # asked for, so it matters
        if port - 1000 > 1024:   # not asked for: the database runs without
            with tempfile.TemporaryDirectory() as d, open(d + "/log", "w+") as log:
                p = subprocess.Popen([b.binary, "--dbpath", d + "/data", "--port", str(port - 1000)], stderr=log)
                Wire(port - 1000).run({"ping": 1, "$db": "admin"})
                time.sleep(.3)
                p.kill()
                p.wait()
                assert "no dashboard" in open(d + "/log").read()
    # open to all, with users
    port = servers.free_port()
    s, _ = b.start("--auth", "--dashboard", f"0.0.0.0:{port}")
    same(Web(port, "db.example").sign_in(), "ok")


# ---- who may do what ----

@test
def rights_are_those_of_the_user(b):
    s, port = b.start("--auth")
    db = Wire(s.port, ("boss", PW))
    db.run({"insert": "c", "documents": [{"_id": 1}], "$db": "shop"})
    for name, roles in {"reader": [{"role": "read", "db": "shop"}], "none": [], "watcher": ["clusterMonitor"], "writer": [{"role": "readWrite", "db": "shop"}]}.items():
        db.run({"createUser": name, "pwd": PW, "roles": roles, "$db": "admin"})
    commands = [("shop", {"find": "c"}), ("shop", {"insert": "c", "documents": [{}]}), ("shop", {"drop": "c2"}), ("other", {"find": "c"}), ("admin", {"usersInfo": {"forAllDBs": True}}), ("admin", {"serverStatus": 1}),
                ("admin", {"createUser": "x", "pwd": "x", "roles": ["root"]}), ("admin", {"killOp": 1, "op": 1}), ("admin", {"getLog": "global"}), ("admin", {"shutdown": 1}), ("admin", {"find": "system.users"}),
                ("admin", {"aggregate": 1, "pipeline": [{"$currentOp": {"allUsers": True}}], "cursor": {}}), ("admin", {"setParameter": 1, "ttlMonitorSleepSecs": 60}), ("local", {"find": "x"})]
    for name in ("reader", "none", "watcher", "writer"):
        w, link = Web(port), Wire(s.port, (name, PW))
        same(w.sign_in(name), "ok")
        for where, c in commands:
            for path in ("command", "look"):
                same((name, c, w.run(c, where, path)), (name, c, link.run({**c, "$db": where}).get("code", "ok")))
        watches = name == "watcher"
        for path in ("now", "past", "slow"):
            same((name, path, w.ask(path).get("code")), (name, path, None if watches else 13))
        same((name, w.ask("limit", {"ms": 5}).get("code")), (name, 13))
    w = Web(port)
    w.sign_in()
    same(w.ask("limit", {"ms": 50}), {"ok": 1.0})
    for bad in (0, -1, 1 << 40, "x", None):
        assert w.ask("limit", {"ms": bad})["ok"] == 0, bad
    same(w.ask("slow")["ms"], 50)


@test
def slow_operations(b):
    s, port = b.start("--auth")
    db = Wire(s.port, ("boss", PW))
    wait = {"$function": {"body": "function() { for (const t = Date.now(); Date.now() - t < 20;); return true }", "args": [], "lang": "js"}}
    db.run({"insert": "c", "documents": [{"_id": 1, "a": 1}], "$db": "shop"})
    w = Web(port)
    w.sign_in()
    w.ask("limit", {"ms": 10})
    q = {"$expr": wait}
    db.run({"find": "c", "filter": {**q, "a": 1}, "$db": "shop"})
    db.run({"update": "c", "updates": [{"q": {**q, "a": 1}, "u": {"$set": {"b": 1}}}], "$db": "shop"})
    # one that changes much, which nothing can move away from the thread that it is on, is noticed too
    db.run({"insert": "many", "documents": [{"_id": i, "a": 0} for i in range(100000)], "$db": "shop"})
    for i in range(20):
        db.run({"update": "many", "updates": [{"q": {}, "u": {"$inc": {"a": 1}}, "multi": True}], "comment": f"n{i}", "$db": "shop"})
    list = w.ask("slow")["list"]
    same(len({d["command"]["comment"] for d in list if d["ns"] == "shop.many" and d["op"] == "update"}), 20)
    list = [d for d in list if d["ns"] == "shop.c"]
    same([(d["op"], d["ns"], d["user"]) for d in list], [("update", "shop.c", "boss@admin"), ("query", "shop.c", "boss@admin")])
    same(([d["command"].get("q", d["command"].get("filter"))["a"] for d in list]), [1, 1])
    # a full list of the largest ones stays small, and passwords never get there
    for i in range(210):
        db.run({"find": "c", "filter": {"$expr": {"$and": [wait, {f"field{k}": "x" * 100 for k in range(200)}]}}, "comment": "y" * 5000, "$db": "shop"} if i % 2 else {"find": "c", "filter": q, "comment": "é" * 300, "$db": "shop"})
    list = w.ask("slow")["list"]
    same(len(list), 200)
    largest = max(len(bson.encode(d)) for d in list)
    assert largest <= 1200, f"{largest} bytes"
    w.ask("limit", {"ms": 1})   # hashing a password takes longer
    db.run({"createUser": "secret", "pwd": "s3cr3t", "roles": [], "$db": "admin"})
    db.run({"updateUser": "secret", "pwd": "s3cr3t2", "$db": "admin"})
    w.run({"updateUser": "secret", "pwd": "s3cr3t3", "$db": "admin"})
    Web(port).sign_in("secret", "s3cr3t3")
    list = w.ask("slow")["list"]
    assert "s3cr3t" not in str(list), [d for d in list if "s3cr3t" in str(d)]


@test
def counters(b):
    s, port = b.start()
    w, db = Web(port), Wire(s.port)
    read = lambda: [x[0] for x in __import__("struct").iter_unpack("<d", w.ask("now")["v"])]
    before = read()
    for _ in range(50):
        w.run({"find": "c"}, "shop", "look")   # what the page itself asks isn't counted
    same(read()[:7], before[:7])
    for i in range(20):
        db.run({"insert": "c", "documents": [{}], "$db": "shop"})
        db.run({"find": "c", "$db": "shop"})
    after = read()
    same([after[i] - before[i] for i in (0, 1, 8, 10)], [20, 20, 20, 20])
    time.sleep(6)
    past = w.ask("past")
    same((past["step"], past["most"], len(past["v"]) % 80), (5, 720, 0))
    assert 1 <= len(past["v"]) // 80 <= 3


# ---- broken requests and floods ----

def raw(port, data, wait=5):
    """What comes back for these bytes."""
    with socket.create_connection(("127.0.0.1", port), 5) as c:
        c.settimeout(wait)
        got = b""
        try:
            c.sendall(data)
            while d := c.recv(65536):
                got += d
        except (TimeoutError, ConnectionError):
            pass
        return got


@test
def broken_requests(b):
    s, port = b.start("--auth")
    host = f"Host: localhost:{port}\r\n"
    post = f"POST /api/state HTTP/1.1\r\n{host}Content-Type: application/bson\r\n"
    for name, data, want in [
        ("two hosts", f"GET / HTTP/1.1\r\n{host}{host}\r\n", b"400"), ("no host", "GET / HTTP/1.1\r\n\r\n", b"400"), ("two lengths", f"{post}Content-Length: 5\r\nContent-Length: 6\r\n\r\n", b"400"),
        ("chunks", f"{post}Transfer-Encoding: chunked\r\n\r\n0\r\n\r\n", b"400"), ("a negative length", f"{post}Content-Length: -5\r\n\r\n", b"400"), ("a huge length", f"{post}Content-Length: 99999999999999999999999\r\n\r\n", b"400"),
        ("too long a body", f"{post}Content-Length: 70000\r\n\r\n", b"413"), ("a long head", f"GET / HTTP/1.1\r\n{host}X: {'a' * 40000}\r\n\r\n", b"431"), ("a wrong method", f"PUT / HTTP/1.1\r\n{host}\r\n", b"400"),
        ("an address of another server", f"GET http://x/ HTTP/1.1\r\n{host}\r\n", b"400"), ("a folded header", f"GET / HTTP/1.1\r\n{host} x: y\r\n\r\n", b"400"), ("a line break in a header", f"GET / HTTP/1.1\r\n{host}X: a\nb: c\r\n\r\n", b"400"),
        ("a line break in the host", f"GET / HTTP/1.1\r\nHost: localhost\nX: y\r\n\r\n", b"400"), ("no BSON", f"{post}Content-Length: 5\r\n\r\nhello", b"400"), ("BSON that lies about its length", f"{post}Content-Length: 6\r\n\r\n\5\0\0\0\0\0", b"400"),
    ]:
        got = raw(port, data.encode("latin-1"))
        assert got.startswith(b"HTTP/1.1 " + want) or name in ("a long head", "too long a body") and not got, (name, got[:100])
    w = Web(port)
    w.sign_in()
    for body in ({}, {"$db": "admin"}, {"ping": 1}, {"ping": 1, "$db": "a.b"}, {"ping": 1, "$db": 5}, {"nonsense": 1, "$db": "admin"}, {"\u00e9": 1, "$db": "admin"}, {"getMore": 5, "collection": "c", "$db": "shop"},
                 {"saslStart": 1, "$db": "admin"}, {"logout": 1, "$db": "admin"}, {"hello": 1, "topologyVersion": {"processId": bson.ObjectId(), "counter": bson.Int64(0)}, "maxAwaitTimeMS": 100, "$db": "admin"}):
        r = w.ask("command", body)
        assert r == 400 or isinstance(r, dict) and "ok" in r, (body, r)
    same(w.run({"ping": 1}), "ok")


# ---- connections that stay open ----

class Link:
    """One connection, for request after request."""
    def __init__(self, port, tls=None, at="127.0.0.1"):
        self.port, self.sock = port, socket.create_connection((at, port), 5)
        if tls:
            self.sock = tls.wrap_socket(self.sock, server_hostname="localhost")
        self.sock.settimeout(15)

    def head(self, path="/icon.svg", body=None, **more):
        all = {"Host": f"localhost:{self.port}"} | ({} if body is None else {"Content-Type": "application/bson", "Content-Length": len(body)}) | {k.replace("_", "-"): v for k, v in more.items()}
        return (f"{'GET' if body is None else 'POST'} {path} HTTP/1.1\r\n" + "".join(f"{k}: {v}\r\n" for k, v in all.items()) + "\r\n").encode() + (body or b"")

    def get(self):
        """The status of the next answer and whether the connection stays, or None if it has ended."""
        got = b""
        try:
            while b"\r\n\r\n" not in got:
                if not (d := self.sock.recv(1)):
                    return None
                got += d
            left = int(re.search(rb"Content-Length: (\d+)", got)[1])
            while left:
                left -= len(self.sock.recv(min(left, 65536))) or left
        except ConnectionError:
            return None
        return int(got[9:12]), b"\r\nConnection: keep-alive\r\n" in got

    def ask(self, *a, **more):
        self.sock.sendall(self.head(*a, **more))
        return self.get()

    def ended(self):
        """Nothing more comes, and the other side has hung up."""
        return self.get() is None


PING = bson.encode({"ping": 1, "$db": "admin"})


@test
def few_connections_wait_and_not_for_long(b):
    s, port = b.start()
    all = [Link(port) for _ in range(12)]
    same([c.ask() for c in all], [(200, True)] * 4 + [(200, False)] * 8)
    start = time.time()
    same([c.ended() for c in all[4:]], [True] * 8)
    assert time.time() - start < 1
    time.sleep(3)
    same(all[0].ask(), (200, True))   # which starts its time anew
    same([c.ended() for c in all[1:4]], [True] * 3)
    assert 4.5 < time.time() - start < 6.5, time.time() - start
    same(all[0].ended(), True)
    assert 7.5 < time.time() - start < 9.5, time.time() - start
    same([Link(port).ask() for _ in range(3)], [(200, True)] * 3)   # their places are free again


@test
def waiting_connections_take_no_place_from_others(b):
    port = servers.free_port()
    b.start("--auth", "--dashboard", f"0.0.0.0:{port}")
    with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as u:   # this machine's address in a network counts as another machine
        try:
            u.connect(("192.0.2.1", 9))
            far = u.getsockname()[0]
        except OSError:
            far = None
    for at, most in (("127.0.0.1", 32), (far, 16)):
        if not at:
            continue
        idle = [Link(port, at=at) for _ in range(4)]
        same([c.ask() for c in idle], [(200, True)] * 4)
        busy = [Link(port, at=at) for _ in range(most)]
        for c in busy:
            c.sock.sendall(c.head()[:20])
        time.sleep(.3)
        same((at, idle[0].ask()), (at, None))   # all places are taken: one that waited gets none, as a new one wouldn't
        same((at, Link(port, at=at).ended()), (at, True))
        if at == far:
            same(Link(port).ask(), (200, True))   # one address never takes all
        for c in busy:
            c.sock.sendall(c.head()[20:])
        same((at, [c.get()[0] for c in busy]), (at, [200] * most))
        [c.sock.close() for c in idle + busy]
        time.sleep(.3)


@test
def one_request_never_passes_for_two(b):
    s, port = b.start()
    c = Link(port)
    get, post = c.head("/logo.svg"), c.head("/api/command", PING)
    long = c.head("/api/command", PING, X="")
    fits = c.head("/api/command", PING, X="x" * 9000, Y="y" * (16384 - len(long) - 9000 - 5))   # as much as is read at once
    same(len(fits), 16384)
    tail = b"GET /nothing HTTP/1.1\r\nHost: localhost\r\n\r\n"
    for name, data in [("two pages", get + tail), ("two commands", post + post), ("a page after a command", post + tail), ("one byte more", post + b"\n"), ("a line more", get + b"\r\n"), ("two reads", fits + tail),
                       ("a page with content", c.head("/logo.svg", Content_Length=len(tail)) + tail), ("a page whose content is late", c.head("/logo.svg", Content_Length=len(tail)))]:
        for before in (0, 1):   # as the first request of a connection, and as a later one
            c = Link(port)
            for _ in range(before):
                same(c.ask(), (200, True))
            c.sock.sendall(data)
            got = c.get()
            assert got == (200, False) or name == "two reads" and got is None, (name, before, got)
            same((name, before, c.ended()), (name, before, True))
    for name, more in [("two lengths", f"Content-Length: {len(PING)}\r\nContent-Length: {len(PING)}\r\n"), ("two that differ", f"Content-Length: {len(PING)}\r\nContent-Length: 0\r\n"), ("a list", f"Content-Length: {len(PING)}, {len(PING)}\r\n"),
                       ("a sign", f"Content-Length: +{len(PING)}\r\n"), ("another base", "Content-Length: 0x1f\r\n"), ("a strange space", f"Content-Length: \x0b{len(PING)}\r\n"), ("none", "Content-Length:\r\n"),
                       ("chunks", "Transfer-Encoding: chunked\r\n"), ("chunks and a length", f"Content-Length: {len(PING)}\r\nTransfer-Encoding: chunked\r\n"), ("no chunks", "Transfer-Encoding: identity\r\n"), ("hidden chunks", "Transfer-Encoding : chunked\r\n")]:
        c = Link(port)
        same(c.ask(), (200, True))
        c.sock.sendall(f"POST /api/command HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/bson\r\n{more}\r\n".encode() + PING + tail)
        same((name, c.get(), c.ended()), (name, (400, False), True))
    for more in ({"Connection": "close"}, {"Via": "1.1 x"}):   # who asks for it, and other web servers, which mix the requests of many
        c = Link(port)
        same((more, c.ask(**more)[1], c.ended()), (more, False, True))
    same(raw(port, b"GET /icon.svg HTTP/1.0\r\nHost: localhost\r\n\r\n").count(b"Connection: close"), 1)


@test
def every_request_is_checked(b):
    s, port = b.start("--auth")
    w = Web(port)
    same(w.sign_in(), "ok")
    ask = lambda c, **more: c.ask("/api/command", PING, **more)
    for name, bad, want in [("no cookie", {}, 401), ("a wrong cookie", {"Cookie": w.cookie[:-4] + "beef"}, 401), ("another website", {"Cookie": w.cookie, "Origin": "https://evil.example"}, 403),
                            ("another site", {"Cookie": w.cookie, "Sec_Fetch_Site": "cross-site"}, 403), ("another type", {"Cookie": w.cookie, "Content_Type": "text/plain"}, 403)]:
        c = Link(port)
        same([ask(c, Cookie=w.cookie) for _ in range(3)], [(200, True)] * 3)
        same((name, ask(c, **bad), c.ended()), (name, (want, False), True))
    c, token = Link(port), w.cookie
    same(ask(c, Cookie=token), (200, True))
    w.ask("signout")
    same((ask(c, Cookie=token), c.ended()), ((401, False), True))
    s, port = b.start()
    for bad in ({"Host": "evil.example"}, {"X_Forwarded_For": "1.2.3.4"}):
        c = Link(port)
        same(ask(c), (200, True))
        same((bad, ask(c, **bad), c.ended()), (bad, (403, False), True))


@test
def connections_end_after_errors_and_large_answers(b):
    s, port = b.start("--auth")
    w = Web(port)
    w.sign_in()
    w.ask("command", {"insert": "c", "documents": [{"_id": i, "s": "x" * 100_000} for i in range(4)], "$db": "shop"})
    find = lambda n: bson.encode({"find": "c", "limit": n, "$db": "shop"})
    for name, want, ask in [("not found", (404, False), lambda c: c.ask("/nothing")), ("too large", (413, False), lambda c: c.ask("/api/command", b"", Content_Length=70000)), ("no BSON", (400, False), lambda c: c.ask("/api/state", b"hello")),
                            ("a wrong password", (403, False), lambda c: c.ask("/api/signin", bson.encode({"user": "boss", "pwd": "x"}))), ("a large answer", (200, False), lambda c: c.ask("/api/command", find(4), Cookie=w.cookie)), ("a smaller one", (200, True), lambda c: c.ask("/api/command", find(1), Cookie=w.cookie)),
                            ("a refused command", (200, True), lambda c: c.ask("/api/command", bson.encode({"nonsense": 1, "$db": "admin"}), Cookie=w.cookie))]:
        c = Link(port)
        same(c.ask(), (200, True))
        same((name, ask(c)), (name, want))
        if not want[1]:
            same((name, c.ended()), (name, True))
        c.sock.close()


@test
def stopping_does_not_wait(b):
    for how in ("a signal", "a command"):
        s, port = b.start()
        idle = [Link(port) for _ in range(4)]
        same([c.ask() for c in idle], [(200, True)] * 4)
        start = time.time()
        if how == "a signal":
            s.proc.terminate()
        else:   # the answer to it may still come
            assert idle[0].ask("/api/command", bson.encode({"shutdown": 1, "$db": "admin"})) in ((200, False), None)
        same((how, s.proc.wait(10)), (how, 0))
        assert time.time() - start < 1.5, (how, time.time() - start)


@test
def later_requests_have_no_more_time(b):
    s, port = b.start()
    post = Link(port).head("/api/command", PING)
    def slowly(data, step):
        """Seconds until the server hangs up on a second request that comes a byte at a time."""
        c = Link(port)
        same(c.ask(), (200, True))
        c.sock.settimeout(step)
        start = time.time()
        for i in range(len(data)):
            try:
                c.sock.sendall(data[i:i + 1])
                if not c.sock.recv(1):
                    break
            except TimeoutError:
                continue
            except ConnectionError:
                break
        return time.time() - start
    with concurrent.futures.ThreadPoolExecutor(2) as pool:
        head, body = pool.submit(slowly, post, .5), pool.submit(lambda: slow_body(port, post))
        assert 9 < head.result() < 12, head.result()
        assert 59 < body.result() < 63, body.result()


def slow_body(port, post):
    c = Link(port)
    same(c.ask(), (200, True))
    c.sock.settimeout(70)
    start = time.time()
    c.sock.sendall(post[:-5])
    same(c.ended(), True)
    return time.time() - start


# ---- floods and the rest ----

@test
def random_requests(b):
    s, port = b.start("--auth")
    r, w = random.Random(b.seed), Web(port)
    w.sign_in()
    doc = bson.encode({"aggregate": "c", "pipeline": [{"$match": {"a": {"$in": [1, 2.5, "x"]}}}], "cursor": {}, "$db": "shop"})
    good = f"POST /api/command HTTP/1.1\r\nHost: localhost:{port}\r\nCookie: {w.cookie}\r\nContent-Type: application/bson\r\nContent-Length: {len(doc)}\r\n\r\n".encode() + doc
    end, n = time.time() + b.seconds, 0
    def one(seed):
        r = random.Random(seed)
        d = bytearray(good if r.random() < .8 else r.randbytes(r.randrange(300)))
        for _ in range(r.randrange(1, 6)):
            at = r.randrange(len(d) + 1) if r.random() < .5 or len(d) < len(doc) else len(d) - r.randrange(len(doc))
            match r.randrange(4):
                case 0: d[at:at + 1] = r.randbytes(1)
                case 1: del d[at:at + r.randrange(20)]
                case 2: d[at:at] = r.randbytes(r.randrange(20))
                case 3: d[at:at] = d[r.randrange(len(d) + 1):][:r.randrange(200)]
        raw(port, bytes(d), .05)
    with concurrent.futures.ThreadPoolExecutor(8) as pool:
        while time.time() < end:
            for _ in pool.map(one, [r.random() for _ in range(200)]):
                n += 1
    assert s.proc.poll() is None, s.log()
    assert "panicked" not in s.log(1000), s.log(30)
    same(w.run({"ping": 1}), "ok")
    return f"{n} requests"


@test
def floods(b):
    s, port = b.start("--auth")
    db, w = Wire(s.port, ("boss", PW)), Web(port)
    w.sign_in()
    threads = lambda: int(re.search(r"Threads:\s+(\d+)", open(f"/proc/{s.proc.pid}/status").read())[1])
    same(w.run({"ping": 1}), "ok")
    time.sleep(.5)
    before = threads()   # (each part of the server that works in the background has one)
    # connections that never say anything, or say it slowly: the database goes on, and they are gone after ten seconds
    idle = [socket.create_connection(("127.0.0.1", port)) for _ in range(300)]
    for c in idle[:100]:
        try:
            c.sendall(b"GET / HTTP/1.1\r\nHost: loc")
        except OSError:
            pass
    t = time.time()
    for _ in range(200):
        db.run({"ping": 1, "$db": "admin"})
    assert time.time() - t < 2
    assert threads() < 60, threads()
    time.sleep(11)
    same(w.run({"ping": 1}), "ok")
    [c.close() for c in idle]
    # many good requests at once
    with concurrent.futures.ThreadPoolExecutor(16) as pool:
        same(set(pool.map(lambda _: w.run({"ping": 1}), range(2000))), {"ok"})
    time.sleep(.5)
    assert threads() <= before, (threads(), before)


@test
def encrypted(b):
    import certs
    c = certs.Certificates(b.lab.home + "/certs")
    c.make("ca", [("CN", "authority")], ca=True)
    c.make("server", [("CN", "localhost")], by="ca")
    files = c.home
    for n in ("ca", "server"):
        c.write(n + ".pem", c.key_pem(n), c.pem(n))
    s, port = b.start("--auth", "--tlsMode", "requireTLS", "--tlsCertificateKeyFile", files + "/server.pem", "--tlsCAFile", files + "/ca.pem", user=False)
    trust = ssl.create_default_context(cafile=files + "/ca.pem")
    w = Web(port, tls=trust)   # it has no certificate of its own, which drivers would need
    same(w.ask("state")["first"], True)
    status, h, _ = w.send("/api/first", bson.encode({"user": "boss", "pwd": PW}))
    same((status, "; Secure" in h["Set-Cookie"]), (200, True))
    same(w.run({"ping": 1}), "ok")
    big = w.ask("command", {"insert": "c", "documents": [{"_id": i, "s": "x" * 1_000_000} for i in range(10)], "$db": "shop"})
    same(big["n"], 10)
    same(len(w.ask("command", {"find": "c", "$db": "shop"})["cursor"]["firstBatch"]), 10)
    c, ping = Link(port, trust), [("/api/command", PING)] * 3
    same([c.ask(*p, Cookie=w.cookie) for p in ping], [(200, True)] * 3)
    c.sock.sendall(c.head() * 2)
    same((c.get(), c.ended()), ((200, False), True))
    c = Link(port, trust)
    same(c.ask(), (200, True))
    start = time.time()
    same(c.ended(), True)
    assert 4.5 < time.time() - start < 6.5, time.time() - start
    plain = Web(port)
    status, h, _ = plain.send("/app.js")
    same((status, h["Location"]), (308, f"https://localhost:{port}/app.js"))
    same(plain.ask("signin", {"user": "boss", "pwd": PW}), 403)
    assert not raw(port, b"\x16\x03\x01\x00\x05hello").startswith(b"HTTP")   # a broken handshake gets no HTTP answer
    same(w.run({"ping": 1}), "ok")


@test
def replica_set(b):
    """Writes wait for the other members as they do for drivers."""
    assert "replica set" in (b.refuses("--replSet", "r", "--keyFile", make_key(b), env={"KALKIDB_ROOT_USERNAME": "a", "KALKIDB_ROOT_PASSWORD": "b"}) or "")
    s, port = b.start("--replSet", "r")
    w = Web(port)
    same(w.ask("state")["set"], "r")
    same(w.run({"insert": "c", "documents": [{}]}, "shop"), 10107)
    same(w.run({"replSetInitiate": {"_id": "r", "members": [{"_id": 0, "host": f"127.0.0.1:{s.port}"}]}}), "ok")
    for _ in range(100):
        if w.run({"insert": "c", "documents": [{}]}, "shop") == "ok":
            break
        time.sleep(.1)
    same(w.run({"insert": "c", "documents": [{}], "writeConcern": {"w": "majority", "j": True}}, "shop"), "ok")
    r = w.ask("command", {"insert": "c", "documents": [{}], "writeConcern": {"w": 2, "wtimeout": 200}, "$db": "shop"})
    assert r["n"] == 1 and "writeConcernError" in r, r


def make_key(b):
    path = b.lab.home + "/key"
    with open(path, "w") as f:
        f.write("c2FuZHBpcGVy")
    os.chmod(path, 0o600)
    return path


@test
def memory(b):
    """What the dashboard keeps in memory: 1 to 2 MB once it is in full use, apart from the program itself. Browsers unpack its files themselves."""
    def own(s):
        return int(re.search(r"RssAnon:\s+(\d+)", open(f"/proc/{s.proc.pid}/status").read())[1])
    def use(s):
        db = Wire(s.port)
        for i in range(400):
            db.run({"find": "c", "filter": {f"field{k}": "x" * 20 for k in range(30)}, "$db": "shop"})
        db.close()
    (on, port), (off, _) = b.start(), b.start("--dashboard", "off")
    w = Web(port)
    w.ask("limit", {"ms": 1})
    with concurrent.futures.ThreadPoolExecutor(6) as pool:   # as many as a browser opens
        for _ in range(20):
            list(pool.map(lambda f: w.send(f, headers={"Accept-Encoding": "gzip, deflate"}), FILES))
            list(pool.map(w.ask, ["now", "past", "slow", "state"]))
    use(on), use(off)
    idle = [Link(port) for _ in range(4)]   # and as many as may wait
    same([c.ask("/app.js") for c in idle], [(200, True)] * 4)
    time.sleep(1)
    extra = own(on) - own(off)
    assert extra < 2500, f"{extra} KB"
    return f"{extra} KB, of {own(on)} KB"


def main():
    p = argparse.ArgumentParser()
    p.add_argument("--binary", default=os.path.join(HERE, "../../target/release/kalkidb"))
    p.add_argument("--show", action="store_true", help="also show what went wrong on stderr")
    p.add_argument("--seconds", type=float, default=10, help="for random requests")
    p.add_argument("--seed", type=int, default=1)
    p.add_argument("--only", default="", help="checks with this in their name")
    args = p.parse_args()
    b, failed = Bench(os.path.abspath(args.binary), args.seconds, args.seed), 0

    def run(f):
        try:
            return f(b) or "", None
        except (Exception, SystemExit) as e:
            return f"{type(e).__name__}: {e}", traceback.format_exc()
    tests = [f for f in TESTS if args.only in f.__name__]
    # these measure, so they run alone
    alone = [f for f in tests if f in (memory, names_cannot_be_tried_out)]
    try:
        with concurrent.futures.ThreadPoolExecutor(4) as pool:
            rest = [f for f in tests if f not in alone]
            for f, (detail, error) in [*zip(rest, pool.map(run, rest)), *((f, run(f)) for f in alone)]:
                failed += error is not None
                print(json.dumps({"id": f"dashboard / {f.__name__.replace('_', ' ')}", "area": "Users and security", "feature": "Dashboard", "status": "fail" if error else "pass", "detail": detail}), flush=True)
                if args.show and error:
                    print(error, file=sys.stderr)
        for s in b.lab.procs:
            if s.proc.poll() not in (None, 0, -signal.SIGKILL):
                failed += 1
                print(f"a server ended with {s.proc.returncode}: {s.log()}", file=sys.stderr)
    finally:
        b.lab.close()
    print(f"{len(tests) - failed} of {len(tests)} checks passed", file=sys.stderr)
    sys.exit(failed > 0)


if __name__ == "__main__":
    main()
