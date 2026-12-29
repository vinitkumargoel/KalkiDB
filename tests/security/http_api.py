#!/usr/bin/env python3
"""Attacks the door for programs (--http): keys, what each may do, commands that have no business there, limits, broken requests, proxies.
usage: http_api.py [--show] [--binary target/release/kalkidb] [--only name]

Prints one JSON object per check and exits with 1 if one fails."""
import concurrent.futures
import datetime
import http.client
import json
import os
import signal
import socket
import sys
import time
import uuid

import bson
from bson import Binary, Decimal128, Int64, ObjectId

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
from agents import main
from dashboard import PW, Bench, Web, same, servers
from wire import Wire

TESTS = []
SHOP = [{"db": "shop", "level": "write"}]


def test(f):
    TESTS.append(f)
    return f


class Program:
    def __init__(self, port, key):
        self.port, self.key = port, key

    def send(self, body=b"", headers=None, path="/v1/command", method="POST", link=None):
        """Status, headers and content of an answer."""
        l = link or http.client.HTTPConnection("127.0.0.1", self.port, timeout=40)
        h = {"Content-Type": "application/json", "Authorization": self.key and f"Bearer {self.key}", **(headers or {})}
        l.request(method, path, body, {k: v for k, v in h.items() if v is not None})
        r = l.getresponse()
        content = r.read()
        if not link:
            l.close()
        return r.status, r.headers, content

    def json(self, command, db="shop", **more):
        status, _, content = self.send(json.dumps({**command, "$db": db}).encode(), **more)
        return status, json.loads(content)

    def bson(self, command, db="shop", headers=None, **more):
        status, head, content = self.send(bson.encode({**command, "$db": db}), {"Content-Type": "application/bson", **(headers or {})}, **more)
        same(head["Content-Type"], "application/bson")
        return status, bson.decode(content)

    def ok(self, command, db="shop", **more):
        status, r = self.bson(command, db, **more)
        assert status == 200 and r["ok"] == 1 and not r.get("writeErrors"), (status, r)
        return r

    def code(self, command, db="shop"):
        status, r = self.bson(command, db)
        return status, r.get("code", "ok")


class Lab:
    """A server with some data, its dashboard with a user signed in, and the door for programs."""
    def __init__(self, b, *options):
        self.port = servers.free_port()
        self.s, dash = b.start("--auth", "--http", f"127.0.0.1:{self.port}", *options)
        self.web = Web(dash)
        same(self.web.sign_in(), "ok")
        self.db = Wire(self.s.port, ("boss", PW))
        for db, coll, n in [("shop", "orders", 500), ("shop", "pay", 3), ("other", "things", 3)]:
            self.run({"insert": coll, "documents": [{"_id": i, "n": i % 50} for i in range(n)], "$db": db})

    def run(self, cmd):
        r = self.db.run(cmd)
        assert r["ok"] == 1 and not r.get("writeErrors"), r
        return r

    def manage(self, do, **more):
        r = self.web.ask("keys", {"do": do, **more})
        assert isinstance(r, dict) and r["ok"] == 1, r
        return r

    def program(self, access=SHOP, label="Tester", **more):
        r = self.manage("new", label=label, access=list(access), **more)
        p = Program(self.port, r["key"])
        p.id = r["id"]
        return p


def raw(port, data, wait=5):
    """What comes back on a connection for these bytes, until it ends or is quiet."""
    with socket.create_connection(("127.0.0.1", port), timeout=wait) as s:
        s.sendall(data)
        got = b""
        try:
            while part := s.recv(65536):
                got += part
        except (TimeoutError, ConnectionResetError):
            pass
        return got


# ---- keys ----

@test
def needs_a_sign_in(b):
    for options, word in [(["--http", "0"], "--auth"), (["--http", "0", "--auth", "--configdb", "c/localhost:1"], "--configdb"), (["--http", "nonsense", "--auth"], "--http"), (["--httpProxy", "::1", "--auth"], "--http"),
                          (["--http", "0", "--auth", "--httpProxy", "example.com"], "example.com")]:
        said = b.refuses(*options)
        assert said and word in said, (options, said)
    s, port = b.start()
    same(Web(port).ask("keys", {"do": "list"})["ok"], 0)
    same("httpPort" in Web(port).ask("state"), False)


@test
def keys(b):
    lab = Lab(b)
    a = lab.program()
    same(a.ok({"count": "orders"})["n"], 500)
    kid = a.key.split("_")[2]
    for key in (None, "", "x", a.key[:-1], a.key + "0", a.key[:-1] + ("0" if a.key[-1] != "0" else "1"), a.key.upper(), f"kalki_api_{kid}_", f"kalki_api_{kid}", "kalki_api__", f"kalki_{kid}_{a.key[-64:]}", PW):
        status, head, content = Program(lab.port, key).send(b'{"ping":1,"$db":"shop"}')
        same((key, status, head["WWW-Authenticate"], json.loads(content)["code"]), (key, 401, 'Bearer realm="KalkiDB"', 18))
    for auth in (a.key, f"Basic {a.key}", f"bearer{a.key}", "Bearer"):
        same((auth, a.send(b"{}", {"Authorization": auth})[0]), (auth, 401))
    # it opens nothing else, and nobody can read it afterwards
    same(Web(lab.web.port).send("/api/command", bson.encode({"ping": 1, "$db": "admin"}), {"Authorization": f"Bearer {a.key}"})[0], 401)
    shown = repr(lab.manage("list")) + repr(lab.run({"usersInfo": {"forAllDBs": True}, "$db": "admin"})) + repr(lab.run({"getLog": "global", "$db": "admin"})) + lab.s.log(10**6)
    assert a.key.split("_")[3] not in shown
    old, a.key = a.key, lab.manage("key", id=a.id)["key"]
    same((Program(lab.port, old).send(b"{}")[0], a.json({"ping": 1})[0]), (401, 200))
    lab.manage("stop", id=a.id)
    status, r = a.json({"ping": 1})
    assert status == 403 and "stopped" in r["errmsg"], (status, r)
    lab.manage("stop", id=a.id, stopped=False)
    same(a.json({"ping": 1})[0], 200)
    lab.manage("delete", id=a.id)
    same(a.json({"ping": 1})[0], 401)
    same((lab.manage("list")["keys"], lab.run({"rolesInfo": 1, "$db": "admin"})["roles"]), ([], []))


@test
def keys_that_end_and_a_restart(b):
    lab = Lab(b)
    a, stays = lab.program(expires=datetime.datetime.now(datetime.timezone.utc) + datetime.timedelta(seconds=1.5)), lab.program()
    same(a.json({"ping": 1})[0], 200)
    time.sleep(1.6)
    status, r = a.json({"ping": 1})
    assert status == 401 and "expired" in r["errmsg"], (status, r)
    lab.s.restart("kill")
    for _ in range(100):
        try:
            same(stays.ok({"count": "orders"})["n"], 500)
            break
        except ConnectionRefusedError:
            time.sleep(.05)
    else:
        raise AssertionError("the door did not open again")


@test
def only_who_manages_users_makes_keys(b):
    lab = Lab(b)
    for user, roles in [("reader", ["readAnyDatabase"]), ("owner", [{"role": "dbOwner", "db": "shop"}])]:
        lab.run({"createUser": user, "pwd": PW, "roles": roles, "$db": "admin"})
        w = Web(lab.web.port)
        same(w.sign_in(user), "ok")
        for do in ("list", "new", "change", "key", "stop", "delete"):
            same((user, do, w.ask("keys", {"do": do, "label": "x", "access": SHOP})["code"]), (user, do, 13))
    same(Web(lab.web.port).ask("keys", {"do": "list"}), 401)
    for wrong in ({"label": ""}, {"label": "a\nb"}, {"access": []}, {"access": [{"db": "admin", "level": "read"}]}, {"access": [{"db": "local", "level": "read"}]}, {"access": [{"db": "config", "level": "read"}]}, {"access": [{"db": "a.b", "level": "read"}]},
                  {"access": [{"db": "shop", "coll": "system.users", "level": "read"}]}, {"access": [{"db": "shop", "level": "root"}]}, {"access": [{"db": "shop"}]}, {"limits": {"seconds": 0}}, {"limits": {"once": 1000}}, {"from": ["nowhere"]}):
        r = lab.web.ask("keys", {"do": "new", "label": "x", "access": SHOP, **wrong})
        same((wrong, r["ok"]), (wrong, 0))
    same((lab.manage("list")["keys"], lab.run({"rolesInfo": 1, "$db": "admin"})["roles"]), ([], []))


# ---- what a key may do ----

@test
def rights(b):
    lab = Lab(b)
    read, write, manage, one = (lab.program([{"db": "shop", "level": l}]) for l in ("read", "write", "manage")), None, None, None
    read, write, manage = read
    one = lab.program([{"db": "shop", "coll": "pay", "level": "write"}])
    index = {"createIndexes": "orders", "indexes": [{"key": {"n": 1}, "name": "n"}]}
    cases = [
        ({"find": "orders", "limit": 1}, "yyyn"), ({"find": "pay"}, "yyyy"), ({"count": "orders"}, "yyyn"), ({"distinct": "orders", "key": "n"}, "yyyn"), ({"listCollections": 1}, "yyyn"), ({"listIndexes": "orders"}, "yyyn"),
        ({"aggregate": "pay", "pipeline": [{"$lookup": {"from": "orders", "localField": "_id", "foreignField": "_id", "as": "o"}}], "cursor": {}}, "yyyn"),
        ({"insert": "pay", "documents": [{}]}, "nyyy"), ({"update": "pay", "updates": [{"q": {"_id": 1}, "u": {"$set": {"a": 1}}}]}, "nyyy"), ({"delete": "pay", "deletes": [{"q": {"_id": 77}, "limit": 1}]}, "nyyy"),
        ({"findAndModify": "pay", "query": {"_id": 1}, "update": {"$set": {"b": 1}}}, "nyyy"), ({"aggregate": "pay", "pipeline": [{"$out": "copy"}], "cursor": {}}, "nyyn"),
        (index, "nnyn"), ({"dropIndexes": "orders", "index": "n"}, "nnyn"), ({"create": "fresh"}, "nyyn"), ({"collMod": "fresh", "validationLevel": "off"}, "nnyn"), ({"drop": "fresh"}, "nnyn"), ({"drop": "copy"}, "nnyn"),
    ]
    for command, want in cases:
        got = "".join({"ok": "y", 13: "n"}.get(p.code(command)[1], "?") for p in (read, write, manage, one))
        same((command, got), (command, want))
        for p in (read, write, manage, one):
            same((command, p.code(command, "other")), (command, (403, 13)))   # another database
    for p in (write, manage):
        for command in ({"aggregate": "pay", "pipeline": [{"$out": {"db": "other", "coll": "x"}}], "cursor": {}}, {"aggregate": "pay", "pipeline": [{"$merge": {"into": {"db": "other", "coll": "x"}}}], "cursor": {}},
                        {"insert": "system.js", "documents": [{"_id": "f"}]}, {"insert": "system.views", "documents": [{"_id": "shop.v"}]}, {"find": "system.profile"}):
            status, code = p.code(command)
            assert status in (400, 403) and code != "ok", (command, status, code)
    same(manage.code({"bulkWrite": 1, "ops": [{"insert": 0, "document": {"_id": "bulk"}}], "nsInfo": [{"ns": "other.things"}]}, "admin"), (403, 13))
    same(sorted(d["_id"] for d in lab.run({"find": "things", "$db": "other"})["cursor"]["firstBatch"]), [0, 1, 2])


@test
def other_commands(b):
    lab = Lab(b)
    a = lab.program([{"db": "shop", "level": "manage"}])
    names = ["createUser", "usersInfo", "updateUser", "createRole", "grantRolesToUser", "shutdown", "setParameter", "getParameter", "getLog", "serverStatus", "listDatabases", "dropDatabase", "renameCollection", "currentOp", "killOp", "fsync", "eval",
             "mapReduce", "replSetGetStatus", "replSetInitiate", "createBackup", "saslStart", "authenticate", "logout", "hello", "isMaster", "applyOps", "validate", "compact", "configureFailPoint", "FIND", "find\0", "", "$db"]
    for name in names:
        for db in ("shop", "admin"):
            status, _, content = a.send(json.dumps({name: 1, "$db": db}).encode())
            assert status in (400, 403) and json.loads(content)["ok"] == 0, (name, status, content)
    for inner in ({"mapReduce": "orders", "map": "x", "reduce": "y", "out": "z"}, {"createUser": "x"}):
        same((inner, a.code({"explain": inner})), (inner, (403, 13)))
    same(a.code({"explain": {"find": "orders"}}), (200, "ok"))
    same(a.code({"explain": {"find": "things"}}, "other"), (403, 13))
    # the command is the first field, whatever comes later
    same(a.code({"find": "orders", "shutdown": 1})[0], 400)
    same(a.send(b'{"find":"orders"}')[0], 400)


@test
def cursors_and_transactions_belong_to_a_key(b):
    lab = Lab(b)
    a, other = lab.program(), lab.program()
    r = a.ok({"find": "orders", "batchSize": 10})
    more = {"getMore": r["cursor"]["id"], "collection": "orders", "batchSize": 1000}
    same(other.code(more), (403, 13))
    same(len(a.ok(more)["cursor"]["nextBatch"]), 490)
    # in JSON the id is written so that JavaScript doesn't round it
    status, r = a.json({"find": "orders", "batchSize": 10})
    n = 10
    while (cid := r["cursor"]["id"]) != 0:
        assert isinstance(cid, dict) or cid < 1 << 53, cid
        status, r = a.json({"getMore": cid, "collection": "orders", "batchSize": 100})
        same(status, 200)
        n += len(r["cursor"]["nextBatch"])
    same(n, 500)


# ---- forms ----

@test
def json_and_bson(b):
    lab = Lab(b)
    a = lab.program()
    d = {"_id": ObjectId(), "d": datetime.datetime(2026, 1, 2, 3, 4, 5, 678000), "l": Int64(2**60), "m": Int64(-2**53), "s": Int64(5), "x": Decimal128("1.10"), "b": Binary(b"\0\xff"), "u": Binary(uuid.uuid4().bytes, 4), "f": 1.5, "t": "é\"\\\n", "a": [1, {"n": None}]}
    a.ok({"insert": "types", "documents": [d]})
    status, r = a.json({"find": "types"})
    got = r["cursor"]["firstBatch"][0]
    same((status, got["_id"], got["d"], got["l"], got["m"], got["s"], got["x"], got["b"], got["f"], got["t"], got["a"]),
         (200, {"$oid": str(d["_id"])}, {"$date": "2026-01-02T03:04:05.678Z"}, {"$numberLong": str(2**60)}, {"$numberLong": str(-2**53)}, 5, {"$numberDecimal": "1.10"}, {"$binary": {"base64": "AP8=", "subType": "0"}}, 1.5, "é\"\\\n", [1, {"n": None}]))
    # what came out goes in again as it was
    same(a.json({"insert": "again", "documents": [got]})[0], 200)
    same(a.ok({"find": "again"})["cursor"]["firstBatch"], a.ok({"find": "types"})["cursor"]["firstBatch"])
    # the sender may ask for the other form
    body = b'{"count":"types","$db":"shop"}'
    same(bson.decode(a.send(body, {"Accept": "application/bson"})[2])["n"], 1)
    same(json.loads(a.send(bson.encode({"count": "types", "$db": "shop"}), {"Content-Type": "application/bson", "Accept": "application/json"})[2])["n"], 1)
    same(a.send(body, {"Content-Type": "application/json; charset=utf-8", "Accept": "*/*"})[0], 200)
    for kind in ("text/plain", None, "application/x-www-form-urlencoded", "application/jsonx"):
        same((kind, a.send(body, {"Content-Type": kind})[0]), (kind, 415))
    for bad in (b"", b"{", b"[]", b"1", b"null", b"{}", b'{"find":"x\0"}', b'{"a\\u0000b":1}', b"\xff\xfe", b'{"a":' * 5000, b"[" * 100000):
        status, _, content = a.send(bad)
        assert status in (400, 403) and json.loads(content)["ok"] == 0, (bad[:20], status, content)
    for bad in (b"", b"\5\0\0\0", b"\5\0\0\0\1", bson.encode({"ping": 1}) + b"\0", b"\xff\xff\xff\x7f\0", os.urandom(200)):
        same((bad[:20], a.send(bad, {"Content-Type": "application/bson"})[0]), (bad[:20], 400))


@test
def errors(b):
    lab = Lab(b)
    a = lab.program()
    status, r = a.bson({"insert": "orders", "documents": [{"_id": 1}]})
    same((status, r["writeErrors"][0]["code"]), (200, 11000))   # as in the protocol: the command itself went well
    status, r = a.json({"find": "orders", "filter": {"$nonsense": 1}})
    same((status, r["ok"], r["codeName"]), (400, 0, "BadValue"))
    same([a.send(path=p, method=m)[0] for p, m in [("/", "GET"), ("/v1/command", "GET"), ("/v1/command", "DELETE"), ("/v1/health", "POST"), ("/mcp", "POST"), ("/api/state", "POST"), ("/v1/command/", "POST")]], [404, 405, 405, 404, 404, 404, 404])
    status, head, content = Program(lab.port, None).send(method="GET", path="/v1/health")
    same((status, json.loads(content)), (200, {"retryableWrites": False, "ok": 1}))
    # a number for repeating a write means nothing to this server, and is no reason to refuse it
    same(a.ok({"insert": "orders", "documents": [{"_id": "t"}], "lsid": {"id": Binary(uuid.uuid4().bytes, 4)}, "txnNumber": Int64(1)})["n"], 1)
    same(a.code({"insert": "orders", "documents": [{}], "lsid": {"id": Binary(uuid.uuid4().bytes, 4)}, "txnNumber": Int64(1), "autocommit": False, "startTransaction": True})[0], 400)


@test
def web_pages(b):
    lab = Lab(b)
    a = lab.program()
    for head in ({"Origin": "https://evil.example"}, {"Origin": f"http://127.0.0.1:{lab.port}"}, {"Origin": "null"}, {"Sec-Fetch-Site": "cross-site"}, {"Sec-Fetch-Site": "same-origin"}):
        status, got, _ = a.send(b'{"ping":1,"$db":"shop"}', head)
        same((head, status, got["Access-Control-Allow-Origin"]), (head, 403, None))
    same(a.send(method="OPTIONS", headers={"Origin": "https://evil.example"})[0], 400)


# ---- limits ----

@test
def limits(b):
    lab = Lab(b)
    slow = {"find": "orders", "filter": {"$where": "sleep(20) || true"}}
    a = lab.program(limits={"seconds": 1})
    for more in ({}, {"maxTimeMS": 60000}, {"maxTimeMS": 0}):
        start = time.time()
        same((more, a.code({**slow, **more})[1]), (more, 50))
        assert time.time() - start < 4
    start = time.time()
    same(a.code({**slow, "maxTimeMS": 100})[1], 50)
    assert time.time() - start < .8
    # what is no time is refused, not replaced
    same(a.code({"find": "orders", "maxTimeMS": "x"})[0], 400)
    # what is left of the time goes for the rest of the cursor
    r = a.ok({"find": "orders", "filter": {"$where": "sleep(5) || true"}, "batchSize": 20})
    start = time.time()
    same(a.code({"getMore": r["cursor"]["id"], "collection": "orders", "batchSize": 1000})[1], 50)
    assert time.time() - start < 4
    few = lab.program(limits={"minute": 5})
    same([few.json({"ping": 1})[0] for _ in range(6)], [200] * 5 + [429])
    status, head, _ = few.send(b'{"ping":1,"$db":"shop"}')
    assert status == 429 and 1 <= int(head["Retry-After"]) <= 13, (status, head["Retry-After"])
    same(a.json({"ping": 1})[0], 200)   # others go on
    two = lab.program(limits={"once": 2, "seconds": 2})
    with concurrent.futures.ThreadPoolExecutor(6) as pool:
        same(sorted(pool.map(lambda _: two.bson(slow)[0], range(6))), [400] * 2 + [429] * 4)
    same(two.json({"ping": 1})[0], 200)
    used = {k["id"]: k for k in lab.manage("list")["keys"]}
    same((used[few.id]["calls"], "last" in used[few.id]), (5, True))


@test
def sizes(b):
    lab = Lab(b)
    a = lab.program()
    big = os.urandom(16 * 1000 * 1000)
    a.ok({"insert": "big", "documents": [{"_id": 1, "b": big}]})
    same(a.ok({"find": "big"})["cursor"]["firstBatch"][0]["b"], big)
    # as text it is a third longer, and still fits
    status, _, content = a.send(json.dumps({"insert": "big", "documents": [{"_id": 2, "b": {"$binary": {"base64": __import__("base64").b64encode(big).decode(), "subType": "0"}}}], "$db": "shop"}).encode())
    same((status, json.loads(content).get("n")), (200, 1))
    same(a.ok({"find": "big", "filter": {"_id": 2}})["cursor"]["firstBatch"][0]["b"], big)
    head = f"POST /v1/command HTTP/1.1\r\nHost: a\r\nAuthorization: Bearer {a.key}\r\nContent-Type: application/json\r\n".encode()
    assert b" 413 " in raw(lab.port, head + b"Content-Length: 25165825\r\n\r\n")
    assert b" 413 " in raw(lab.port, head + b"Transfer-Encoding: chunked\r\n\r\n1800001\r\n")
    # without a key nobody is listened to for long
    assert b" 401 " in raw(lab.port, b"POST /v1/command HTTP/1.1\r\nHost: a\r\nContent-Length: 20000000\r\n\r\n")


# ---- connections ----

@test
def connections_stay_open(b):
    lab = Lab(b)
    a = lab.program()
    link = http.client.HTTPConnection("127.0.0.1", lab.port, timeout=20)
    a.send(b'{"ping":1,"$db":"shop"}', link=link)
    sock = link.sock
    # behind a proxy too, after errors, and whichever way the body comes
    for body, head in [(b'{"ping":1,"$db":"shop"}', {"X-Forwarded-For": "1.2.3.4", "Via": "1.1 x"}), (b'{"nonsense":1}', {}), (b"{", {}), (b"{}", {"Authorization": "Bearer x"}), (iter([b'7\r\n{"ping"\r\n', b'10\r\n:1,"$db":"shop"}\r\n', b"0\r\n\r\n"]), {"Transfer-Encoding": "chunked"}), (b'{"ping":1,"$db":"shop"}', {})]:
        status, got, _ = a.send(body, head, link=link)
        same((head, status, got["Connection"], link.sock is sock), (head, status, "keep-alive", True))
    same(status, 200)
    same(a.send(b'{"ping":1,"$db":"shop"}', {"Connection": "close"})[1]["Connection"], "close")
    # two users on one connection are told apart
    other = lab.program([{"db": "other", "level": "read"}])
    link = http.client.HTTPConnection("127.0.0.1", lab.port, timeout=20)
    for _ in range(3):
        same((a.json({"count": "orders"}, link=link)[0], other.json({"count": "orders"}, link=link)[0], other.json({"count": "things"}, "other", link=link)[0]), (200, 403, 200))


@test
def pieces_and_broken_requests(b):
    lab = Lab(b)
    a = lab.program()
    head = f"POST /v1/command HTTP/1.1\r\nHost: a\r\nConnection: close\r\nAuthorization: Bearer {a.key}\r\nContent-Type: application/json\r\n".encode()
    chunked, ping = head + b"Transfer-Encoding: chunked\r\n\r\n", b'{"ping":1,"$db":"shop"}'
    whole = b"%x\r\n%s\r\n" % (len(ping), ping)
    for good in (whole + b"0\r\n\r\n", b"".join(b"1\r\n%c\r\n" % c for c in ping) + b"0\r\n\r\n", b"0017;a=b\r\n" + ping + b"\r\n0\r\nX: y\r\n\r\n", whole.replace(b"17", b"17 ") + b"000\r\n\r\n"):
        assert raw(lab.port, chunked + good).startswith(b"HTTP/1.1 200"), good
    for bad in (b"-1\r\n", b"+17\r\n" + ping + b"\r\n0\r\n\r\n", b"0x17\r\n" + ping, b"\r\n", b"fffffffff\r\n", b"17\r\n" + ping + b"xx0\r\n\r\n", b"17\n" + ping + b"\n0\n\n", b"1" * 20000, whole + b"0\r\n" + b"X: y\r\n" * 5000):
        got = raw(lab.port, chunked + bad, 2)
        assert b"200 OK" not in got, (bad[:30], got)
    # a request that can be read in two ways is refused before anything is done
    for two in (b"Content-Length: 23\r\nTransfer-Encoding: chunked", b"Transfer-Encoding: chunked\r\nContent-Length: 23", b"Transfer-Encoding: chunked\r\nTransfer-Encoding: chunked", b"Transfer-Encoding: gzip, chunked", b"Transfer-Encoding: xchunked", b"Transfer-Encoding : chunked", b"Content-Length: 23\r\nContent-Length: 23"):
        assert raw(lab.port, head + two + b"\r\n\r\n" + whole + b"0\r\n\r\n").startswith(b"HTTP/1.1 400"), two
    assert raw(lab.port, head.replace(b"1.1", b"1.0") + b"Transfer-Encoding: chunked\r\n\r\n" + whole).startswith(b"HTTP/1.1 400")
    # curl waits for a word before it sends much
    with socket.create_connection(("127.0.0.1", lab.port), timeout=5) as s:
        s.sendall(head + b"Expect: 100-continue\r\nContent-Length: 23\r\n\r\n")
        same(s.recv(100), b"HTTP/1.1 100 Continue\r\n\r\n")
        s.sendall(ping)
        assert s.recv(1000).startswith(b"HTTP/1.1 200")
    # the dashboard still takes no pieces
    assert raw(lab.web.port, b"POST /api/state HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/bson\r\nTransfer-Encoding: chunked\r\n\r\n0\r\n\r\n").startswith(b"HTTP/1.1 400")


@test
def many_at_once(b):
    lab = Lab(b)
    a = lab.program(limits={"once": 128, "minute": 100000})

    def work(n):
        link = http.client.HTTPConnection("127.0.0.1", lab.port, timeout=30)
        for i in range(50):
            same(a.ok({"insert": "many", "documents": [{"_id": f"{n}-{i}"}]}, link=link)["n"], 1)
        link.close()
    with concurrent.futures.ThreadPoolExecutor(64) as pool:
        list(pool.map(work, range(64)))
    same(a.ok({"count": "many"})["n"], 3200)
    # connections that say nothing don't keep others out for good
    idle = [socket.create_connection(("127.0.0.1", lab.port)) for _ in range(300)]
    time.sleep(.2)
    [s.close() for s in idle]
    time.sleep(.3)
    same(a.json({"ping": 1})[0], 200)


@test
def addresses_behind_a_proxy(b):
    ping = b'{"ping":1,"$db":"shop"}'
    for options, hop, want in [([], "10.1.2.3", 403), (["--httpProxy", "127.0.0.1"], "10.1.2.3", 200), (["--httpProxy", "127.0.0.1"], "10.1.2.3, 9.9.9.9", 403), (["--httpProxy", "127.0.0.0/8,9.9.9.9"], "10.1.2.3, 9.9.9.9", 200), (["--httpProxy", "9.9.9.9"], "10.1.2.3", 403)]:
        lab = Lab(b, *options)
        a = lab.program(**{"from": ["10.1.2.0/24"]})
        same((options, hop, a.send(ping, {"X-Forwarded-For": hop})[0]), (options, hop, want))
        same(a.send(ping)[0], 403)


@test
def replica_set(b):
    path = os.path.join(HERE, f".key-http-{os.getpid()}")
    with open(path, "w") as f:
        f.write("c2VjcmV0" * 8)
    os.chmod(path, 0o400)
    try:
        port = servers.free_port()
        s, dash = b.start("--auth", "--replSet", "rs", "--keyFile", path, "--http", f"127.0.0.1:{port}", user=False)
        others = [b.start("--auth", "--replSet", "rs", "--keyFile", path, user=False)[0] for _ in range(2)]
        first = Wire(s.port)
        same(first.run({"replSetInitiate": {"_id": "rs", "members": [{"_id": i, "host": f"localhost:{m.port}", "priority": 1 - min(i, 1)} for i, m in enumerate([s, *others])]}, "$db": "admin"})["ok"], 1)
        for _ in range(200):
            if first.run({"hello": 1, "$db": "admin"}).get("isWritablePrimary"):
                break
            time.sleep(.05)
        same(first.run({"createUser": "boss", "pwd": PW, "roles": ["root"], "$db": "admin"})["ok"], 1)
        web = Web(dash)
        same(web.sign_in(), "ok")
        a, other = (Program(port, web.ask("keys", {"do": "new", "label": "x", "access": SHOP})["key"]) for _ in range(2))
        same(json.loads(a.send(method="GET", path="/v1/health")[2])["retryableWrites"], True)
        a.ok({"insert": "t", "documents": [{"_id": 0}]})
        # a transaction goes over several connections, belongs to its key, and is seen when it is done
        lsid = {"id": Binary(uuid.uuid4().bytes, 4)}
        t = {"lsid": lsid, "txnNumber": Int64(1), "autocommit": False}
        a.ok({"insert": "t", "documents": [{"_id": 1}], **t, "startTransaction": True})
        same(other.code({"insert": "t", "documents": [{"_id": 9}], **t})[0], 400)
        a.ok({"insert": "t", "documents": [{"_id": 2}], **t})
        same(a.ok({"count": "t"})["n"], 1)
        a.ok({"commitTransaction": 1, **t}, "admin")
        same(a.ok({"count": "t"})["n"], 3)
        # a write that is sent twice is done once
        once = {"update": "t", "updates": [{"q": {"_id": 1}, "u": {"$inc": {"n": 1}}}], "lsid": {"id": Binary(uuid.uuid4().bytes, 4)}, "txnNumber": Int64(1)}
        same([a.ok(once)["nModified"] for _ in range(3)], [1, 1, 1])
        same(a.ok({"find": "t", "filter": {"_id": 1}})["cursor"]["firstBatch"], [{"_id": 1, "n": 1}])
        # several commands as one transaction, in one request: all or nothing
        add = lambda i, n: {"update": "t", "updates": [{"q": {"_id": i}, "u": {"$inc": {"m": n}}, "upsert": True}]}
        status, r = ask(a, [add("x", 1), add("y", 1), {"find": "t", "filter": {"m": 1}}], transaction=True, writeConcern={"w": "majority"})
        same((status, r["ok"], len(r["results"]), len(r["results"][2]["cursor"]["firstBatch"])), (200, 1, 3, 2))
        for bad in ({"insert": "t", "documents": [{"_id": "x"}]}, {"find": "t", "filter": {"$no": 1}}, {"insert": "u", "documents": [{}], "$db": "other"}):
            status, r = ask(a, [add("x", 1), bad, add("y", 1)], transaction=True)
            same((r["ok"], r["failed"], "results" in r, status), (0, 1, False, 403 if "$db" in bad else 400))
        same([d["m"] for d in a.ok({"find": "t", "filter": {"m": {"$exists": True}}})["cursor"]["firstBatch"]], [1, 1])
        for bad in ({"commitTransaction": 1}, {"abortTransaction": 1}, {**add("x", 1), "autocommit": True}, {**add("x", 1), "txnNumber": Int64(5)}, {"getMore": Int64(1), "collection": "t"}):
            same(ask(a, [add("x", 1), bad], transaction=True)[0], 400)
        # those that come into conflict run again, and none is lost or done twice
        with concurrent.futures.ThreadPoolExecutor(6) as pool:
            done = list(pool.map(lambda _: ask(a, [add("x", 1), add("y", -1)], transaction=True), range(60)))
        n = sum(r["ok"] == 1 for _, r in done)
        assert n >= 50 and all(r["ok"] or "TransientTransactionError" in r["errorLabels"] for _, r in done), n
        same([a.ok({"find": "t", "filter": {"_id": i}})["cursor"]["firstBatch"][0]["m"] for i in "xy"], [1 + n, 1 - n])
        same(Wire(s.port, ("boss", PW)).run({"serverStatus": 1, "$db": "admin"})["transactions"]["currentOpen"], 0)
        # waiting for members that aren't there ends with the key's time, and says that the write is done
        w = Program(port, web.ask("keys", {"do": "new", "label": "w", "access": SHOP, "limits": {"seconds": 1}})["key"])
        same(w.ok({"insert": "t", "documents": [{"_id": "v"}], "writeConcern": {"w": 3, "wtimeout": 20000}})["n"], 1)
        others[1].stop(signal.SIGKILL)
        start = time.time()
        status, r = w.bson({"insert": "t", "documents": [{"_id": "w"}], "writeConcern": {"w": 3}})
        same((status, r["n"], r["writeConcernError"]["code"]), (200, 1, 64))
        assert 2 < time.time() - start < 6
    finally:
        os.unlink(path)


# ---- several commands in one request ----

def ask(p, commands, headers=None, **more):
    status, _, content = p.send(bson.encode({"commands": commands, "$db": "shop", **more}), {"Content-Type": "application/bson", **(headers or {})}, path="/v1/batch")
    return status, bson.decode(content)


@test
def batches(b):
    lab = Lab(b)
    p, reader = lab.program(), lab.program([{"db": "shop", "level": "read"}])
    put = lambda i: {"insert": "t", "documents": [{"_id": i}]}
    status, r = ask(p, [put(1), {"find": "t"}, {"count": "orders"}])
    same((status, r["ok"], len(r["results"]), r["results"][1]["cursor"]["firstBatch"], r["results"][2]["n"]), (200, 1, 3, [{"_id": 1}], 500))
    status, _, content = p.send(json.dumps({"commands": [{"count": "t", "$db": "shop"}]}).encode(), path="/v1/batch")
    same((status, json.loads(content)), (200, {"results": [{"n": 1, "ok": 1}], "ok": 1}))
    # the first that fails is the last, unless told otherwise
    same([len(ask(p, [put(2), put(1), put(3)], **m)[1]["results"]) for m in ({}, {"ordered": False})], [2, 3])
    same(p.ok({"count": "t"})["n"], 3)
    same([x.get("code") for x in ask(p, [{"find": "t", "filter": {"$no": 1}}, put(9)])[1]["results"]], [2])
    # each command has the rights of the key, and nothing that has no door gets in between others
    same([x.get("code") for x in ask(reader, [{"count": "t"}, put(9)])[1]["results"]], [None, 13])
    same([x.get("code") for x in ask(p, [{"count": "things", "$db": "other"}])[1]["results"]], [13])
    for bad in ({"createUser": "x", "pwd": "x", "roles": []}, {"dropDatabase": 1}, {"explain": {"insert": "t"}}, {"commands": []}, {}, {"eval": "1"}):
        same((bad, ask(p, [put(9), bad])[0]), (bad, 403))
    for bad in ([], [1], [put(9)] * 101, "x", {}):
        same(ask(p, bad)[0], 400)
    for more in ({"lsid": 1}, {"transaction": 1}, {"writeConcern": {"w": 1}}, {"ordered": False, "transaction": True}, {"impersonatedUser": "boss"}):
        same((more, ask(p, [put(9)], **more)[0]), (more, 400))
    same(p.ok({"count": "t", "query": {"_id": 9}})["n"], 0)
    same(p.send(b"{}", path="/v1/batch", method="GET")[0], 405)
    same(Program(p.port, "kalki_api_x").send(b"{}", path="/v1/batch")[0], 401)
    same(p.send(b"{}", {"Origin": "https://evil.example"}, path="/v1/batch")[0], 403)
    # without a replica set there are no transactions, and then nothing is done
    status, r = ask(p, [put(20), put(21)], transaction=True)
    same((status, r["ok"], r["failed"], p.ok({"count": "t"})["n"]), (400, 0, 0, 3))


@test
def batches_keep_to_the_limits(b):
    lab = Lab(b)
    p = lab.program(limits={"minute": 10})
    same(ask(p, [{"count": "orders"}] * 6)[0], 200)
    status, r = ask(p, [{"count": "orders"}] * 6)
    same((status, "10 commands a minute" in r["errmsg"]), (429, True))
    # the time of the key is for all of them together
    p = lab.program(limits={"seconds": 1})
    slow = {"aggregate": "orders", "pipeline": [{"$match": {"n": {"$gte": 0}}}, *[{"$lookup": {"from": "orders", "as": f"x{i}", "pipeline": [{"$match": {"$expr": {"$ne": ["$n", {"$rand": {}}]}}}, {"$count": "n"}]}} for i in range(9)]], "cursor": {}}
    start = time.time()
    status, r = ask(p, [slow] * 20, ordered=False)
    assert status == 200 and time.time() - start < 4 and r["results"][-1]["ok"] == 0, (status, time.time() - start)
    # and so is the size of the answer
    p = lab.program()
    lab.run({"insert": "big", "documents": [{"_id": i, "x": "x" * 5_000_000} for i in range(3)], "$db": "shop"})
    status, r = ask(p, [{"find": "big"}] * 100)
    same((status, r["results"][-1]["code"], len(r["results"]) < 5), (200, 10334, True))


@test
def the_atlas_data_api(b):
    lab = Lab(b)
    p, reader = lab.program(), lab.program([{"db": "shop", "level": "read"}])
    def act(name, who=p, accept="application/json", kind="application/json", key="apiKey", path="/app/data-x/endpoint/data/v1/action/", more=None, **body):
        status, h, content = who.send(json.dumps({"dataSource": "Cluster0", "database": "shop", "collection": "t", **body}).encode(), {"Authorization": None, key: who.key, "Content-Type": kind, "Accept": accept, **(more or {})}, path=path + name)
        return status, json.loads(content)
    ok = lambda *a, **k: (lambda r: r[1] if r[0] == 200 else 1 / 0)(act(*a, **k))
    one = ok("insertOne", document={"n": 1, "at": {"$date": "2024-01-02T03:04:05Z"}, "big": {"$numberLong": "5"}})["insertedId"]
    assert ObjectId.is_valid(one)
    same(ok("findOne", filter={"_id": {"$oid": one}}), {"document": {"_id": one, "n": 1, "at": "2024-01-02T03:04:05.000Z", "big": 5}})
    same(ok("findOne", filter={"n": 1}, accept="application/ejson", kind="application/ejson")["document"]["_id"], {"$oid": one})
    same(ok("findOne", filter={"n": 77}), {"document": None})
    same(ok("insertMany", documents=[{"_id": 1, "n": 2}, {"_id": "b", "n": 3}]), {"insertedIds": [1, "b"]})
    same(ok("find", filter={"n": {"$gt": 1}}, sort={"n": -1}, projection={"_id": 0}, limit=1), {"documents": [{"n": 3}]})
    same(ok("find", collection="orders", filter={}, skip=490)["documents"][0]["_id"], 490)
    same(len(ok("find", collection="orders", filter={})["documents"]), 500)
    same(ok("updateOne", filter={}, update={"$inc": {"n": 10}}), {"matchedCount": 1, "modifiedCount": 1})
    same(ok("updateMany", filter={}, update={"$set": {"z": 1}}), {"matchedCount": 3, "modifiedCount": 3})
    same(ok("updateOne", filter={"_id": 9}, update={"$set": {"z": 1}}, upsert=True), {"matchedCount": 0, "modifiedCount": 0, "upsertedId": 9})
    same(ok("aggregate", pipeline=[{"$group": {"_id": None, "n": {"$sum": 1}}}]), {"documents": [{"_id": None, "n": 4}]})
    same([ok("deleteOne", filter={"z": 1}), ok("deleteMany", filter={"z": 1})], [{"deletedCount": 1}, {"deletedCount": 3}])
    same(ok("findOne", key="api-key", path="/endpoint/data/beta/action/", filter={}), {"document": None})
    # wrong use must change nothing
    ok("insertOne", document={"_id": 1, "keep": 1})
    for name, body in [("deleteMany", {}), ("updateMany", {"filter": {}}), ("updateOne", {"filter": {}, "update": {"a": 1}}), ("updateOne", {"filter": {}, "update": {}}), ("deleteMany", {"filter": {}, "limit": 1}), ("deleteMany", {"filter": []}),
                       ("insertMany", {"documents": [1]}), ("insertMany", {"documents": []}), ("insertOne", {"document": {"_id": 1}}), ("find", {"filter": {"$no": 1}}), ("find", {"filter": {}, "$db": "other"}), ("insertOne", {"document": {}, "collection": ""})]:
        status, r = act(name, **body)
        same((name, body, status, sorted(r)), (name, body, 400, ["error", "error_code", "link"]))
    same(ok("find", filter={}), {"documents": [{"_id": 1, "keep": 1}]})
    # the rights are those of the key, whichever way it comes
    same([act("deleteMany", reader, filter={})[0], act("find", database="other", collection="things", filter={})[0], act("find", database="admin", collection="system.users", filter={})[0]], [403] * 3)
    same([act("aggregate", reader, pipeline=[{"$out": "t"}])[0], act("aggregate", reader, pipeline=[{"$lookup": {"from": {"db": "other", "coll": "things"}, "as": "x", "pipeline": []}}])[0] in (400, 403)], [403, True])
    same([act("drop", filter={})[0], act("find/", filter={})[0], act("find", kind="text/plain", filter={})[0], act("find", more={"Origin": "https://x.example"}, filter={})[0]], [404, 404, 415, 403])
    status, r = act("find", Program(p.port, "nonsense"), filter={})
    same((status, r["error_code"]), (401, "InvalidSession"))
    same(p.send(b'{"ping": 1, "$db": "admin"}', {"Authorization": None, "apiKey": p.key})[0], 401)   # only at these addresses


if __name__ == "__main__":
    main(TESTS, "http api", "HTTP API")
