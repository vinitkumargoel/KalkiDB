#!/usr/bin/env python3
"""Checks that the serious bugs an audit of the source found stay fixed. Each case once stopped the server, took all of its
memory, lost documents or gave rights away.
usage: audit.py <server binary> <free port> [section]...      sections: script query wire replies rights set cluster
Uses up to 5 ports from the given one on."""
import ctypes, ctypes.util, hashlib, os, random, resource, select, shutil, socket, ssl, struct, subprocess, sys, tempfile, threading, time, uuid, zlib
import bson, pymongo
from bson import Binary, Timestamp
from bson.raw_bson import RawBSONDocument
from pymongo.errors import PyMongoError
from pymongo.write_concern import WriteConcern

binary, port, wanted = sys.argv[1], int(sys.argv[2]), sys.argv[3:]
bad = done = 0
servers = []
def check(ok, what):
    global bad, done
    done += 1
    if not ok:
        bad += 1
        print("FAILED:", str(what)[:500], flush=True)

class Server:
    """`gb`: the memory it may have."""
    def __init__(self, at, *flags, gb=4, data=True):
        self.port, self.flags, self.gb, self.dir = at, flags, gb, tempfile.mkdtemp(prefix="audit")
        if data: self.flags += ("--dbpath", self.dir)
        self.start(); servers.append(self)
    def start(self):
        limit = lambda: resource.setrlimit(resource.RLIMIT_DATA, (self.gb << 30, self.gb << 30))
        self.log = open(self.dir + ".log", "a")
        self.p = subprocess.Popen([binary, "--port", str(self.port), *self.flags], stdout=self.log, stderr=self.log, preexec_fn=limit)
        for _ in range(200):
            try: return socket.create_connection(("127.0.0.1", self.port), 1).close()
            except OSError: time.sleep(.05)
    def alive(self): return self.p.poll() is None
    def peak(self): return next(int(l.split()[1]) // 1024 for l in open(f"/proc/{self.p.pid}/status") if l.startswith("VmHWM"))
    def text(self): return open(self.dir + ".log", errors="replace").read()
    def stop(self, sig=9): self.p.send_signal(sig); self.p.wait()
    def end(self):
        check(self.alive(), f"the server on port {self.port} died: {self.p.returncode} {self.text()[-400:]}")
        self.stop(); t = self.text()
        check("panicked" not in t, "internal failure: " + "\n".join(l for l in t.splitlines() if "panicked" in l)[:400])
        shutil.rmtree(self.dir); os.unlink(self.dir + ".log")
def client(at=None, user=None, src="admin", **o):
    if user: o |= {"username": user, "password": "pw", "authSource": src}
    return pymongo.MongoClient("127.0.0.1", at or port, directConnection=True, serverSelectionTimeoutMS=5000, socketTimeoutMS=60000, retryReads=False, retryWrites=False, **o)
def member(at, name, *flags, **o):
    s = Server(at, "--replSet", name, *flags, **o)
    client(at).admin.command("replSetInitiate", {"_id": name, "members": [{"_id": 0, "host": f"127.0.0.1:{at}"}], **({"configsvr": True} if "--configsvr" in flags else {})})
    primary(at)
    return s
def primary(at):
    for _ in range(200):
        try:
            if client(at).admin.command("hello").get("isWritablePrimary"): return
        except PyMongoError: pass
        time.sleep(.05)
    check(False, "no primary")
def answer(f):
    """What a call gives, or the code of its error."""
    try: return f()
    except PyMongoError as e: return getattr(e, "code", None) or type(e).__name__
def cases(all_, ask, server, most=700):
    """Runs each case. `want`: the answer; an error code; None: any error; ...: any answer or error."""
    for name, (what, want) in all_.items():
        t, failed = time.time(), False
        try: got = ask(what)
        except PyMongoError as e: got, failed = getattr(e, "code", None) or type(e).__name__, True   # a result may be a number too
        took = time.time() - t
        if not server.alive(): check(False, f"{name}: the server died"); server.start(); primary(server.port) if "--replSet" in server.flags else None; continue
        check(want is ... or (failed and got not in ("AutoReconnect", 1) if want is None else got == want), f"{name}: {str(got)[:200]}, not {want}")
        check(took < 15 and server.peak() < most, f"{name}: {took:.1f} s, {server.peak()} MB")
        open(f"/proc/{server.p.pid}/clear_refs", "w").write("5")

def certificate():
    """A directory with a key and a certificate that signs itself."""
    d = tempfile.mkdtemp(prefix="audit"); subprocess.run(["openssl", "req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "2", "-keyout", "k", "-out", "c", "-subj", "/CN=localhost"], cwd=d, check=True, capture_output=True)
    open(d + "/kc", "w").write(open(d + "/k").read() + open(d + "/c").read()); return d
def encrypted(mode, d): return "--tlsMode", mode, "--tlsCertificateKeyFile", d + "/kc", "--tlsCAFile", d + "/c", "--tlsAllowConnectionsWithoutCertificates"

# documents that no driver would send: elements by hand
el = lambda t, k, v=b"": bytes([t]) + k.encode() + b"\0" + v
i32 = lambda n: struct.pack("<i", n)
def doc(*els): b = b"".join(els); return i32(len(b) + 5) + b + b"\0"
raw = lambda *els: RawBSONDocument(doc(*els))
def binary_(b, kind): return struct.pack("<iB", len(b), kind) + b
def send(at, d):
    """Sends a command as it is. None: the connection was closed."""
    with socket.create_connection(("127.0.0.1", at), 60) as s:
        s.sendall(struct.pack("<iiiiIB", 21 + len(d), 1, 0, 2013, 0, 0) + d); b = b""
        while len(b) < 4 or len(b) < struct.unpack("<i", b[:4])[0]:
            x = s.recv(1 << 16)
            if not x: return None
            b += x
    return bson.decode(b[21:])
admin = el(2, "$db", i32(6) + b"admin\0")

# ---- JavaScript ----

def script():
    s = Server(port); c = client().t; c.c.insert_one({"_id": 1})
    J = {
        # time and memory that were not counted
        "jobs": ("var f=()=>1;for(;;)__job(f)", None), "replacement grows": ("return ('b'+'a'.repeat(1e7)).replace('b',\"$'\".repeat(1e6)).length", None),
        "stringify indents": ("let a=Array(1e6).fill(null);for(let i=0;i<990;i++)a=[a];return JSON.stringify(a,null,10).length", None),
        "stringify shares": ("var x=Array(1000).fill(1.5),y=Array(1000).fill(x),z=Array(1000).fill(y);return JSON.stringify(z).length", None),
        "large keys of sets": ("var s='x'.repeat(1e7),a=[];for(;;)a.push(new Set([s]))", None), "names": ("var o={},s='x'.repeat(1e6);for(var i=0;;i++)o[s+i]", None),
        "symbols": ("var s='x'.repeat(1e6);for(var i=0;;i++)Symbol(s+i)", None), "programs": ("var s='x'.repeat(1e6);for(var i=0;;i++)Function('//'+s+i)", None),
        "tojson pads": ("return tojson({a:1},'x'.repeat(9e7),false,100)", None), "tojson nests": ("var s='y'.repeat(2e7),a=1;for(var i=0;i<90;i++)a=[s,a];return tojson(a).length", None),
        "join nests": ("var s='y'.repeat(2e7),a=1;for(var i=0;i<90;i++)a=[s,a];return a.join().length", None), "wide string": ("let s='é'.repeat(64);while(s.length<5e8)s+=s;return s.charCodeAt(0)", None),
        "wide strings compared": ("let s='é'.repeat(64);while(s.length<6e7)s+=s;let a=[];for(let i=0;i<100;i++)a.push(s+i);return a.indexOf('q'.repeat(a[0].length))", None),
        "search in vain": ("return 'é'.repeat(4e6).indexOf('é'.repeat(2e6)+'a')", None), "many names": (";".join(f"a['k{i}']" for i in range(120_000)), ...),
        # the stack
        "bound length": ("var f=()=>1;for(var i=0;i<3e5;i++)f=f.bind();return f.length", 0), "bound instanceof": ("var f=function(){};for(var i=0;i<3e5;i++)f=f.bind();return ({}) instanceof f", False),
        "long chains nested": ("return " + "(" * 500 + "a" + (".b" * 600 + ")") * 500, None), "long sums nested": ("return " + "(" * 300 + "1" + ("+1" * 600 + ")") * 300, None), "code of itself": ("var o={};o.c=new Code('x',o);return o", None),
        # and what has to go on working
        "bound twice": ("function A(){};var b=A.bind().bind();return [new A instanceof b,({}) instanceof b]", [True, False]), "bound name": ("var f=function foo(a,b,c){}.bind().bind(1,2);return [f.name,f.length]", ["bound bound foo", 2]),
        "sets": ("var s=new Set,m=new Map;for(var i=0;i<1e5;i++){s.add('k'+i);m.set('k'+i,i);s.delete('k'+(i-5))}m.clear();return [s.size,m.size]", [5, 0]), "chain": ("var a={};a.b=a;return a" + ".b" * 1000 + "===a", True),
        "nested sum": ("return " + "(" * 300 + "1" + "+1)" * 300, 301), "code": ("return {a:new Code('x',{b:{c:1}})}", {"a": bson.Code("x", {"b": {"c": 1}})}), "wide pieces": ("let s='';for(let i=0;i<1e5;i++)s+='é'+i;return s.length", 588890),
        "patterns after wide characters": ("return ['😀a'.match(/😀/)[0],'a😀b'.replace(/😀/,'x'),'a😀b'.match(/b/)[0],'a😀b'.search(/b/),'Hi 😀!'.replace(/😀/g,''),'😀Bob'.replace(/Bob/,'Ann'),'éa'.replace(/a/,'b')]", ["😀", "axb", "b", 3, "Hi !", "😀Ann", "éb"]),
        "finds": ("return ['éabcé'.indexOf('cé'),'éabé'.lastIndexOf('é'),'aba'.lastIndexOf('a',1),'éa'.indexOf('q'),'abab'.lastIndexOf('ab'),'é'.indexOf(''),'xéx'.indexOf('x',1)]", [3, 3, 0, -1, 2, 0, 2]),
    }
    cases(J, lambda b: next(c.c.aggregate([{"$project": {"r": {"$function": {"body": "function(){" + b + "}", "args": [], "lang": "js"}}}}], maxTimeMS=5000)).get("r"), s)
    s.end()

# ---- queries and pipelines ----

def query():
    s = member(port, "r"); d = client().t; desc = list(range(9, 0, -1)); E = {"_id": 0}
    for n in "cg": d[n].insert_many([{"_id": i, "a": i} for i in range(1, 10)])
    d.g.create_index("a"); d.o.insert_one({"_id": 1, "ids": desc}); d.create_collection("gv", viewOn="g", pipeline=[])
    one = lambda p, c="o", **k: list(d[c].aggregate(p, **k)); many = lambda n, v: {f"k{i}": v for i in range(n)}
    get = lambda e: [x.get("r") for x in one([{"$project": {"r": e}}], maxTimeMS=5000)][0]
    joined = lambda c, f: len(one([{"$lookup": {"from": c, "localField": "ids", "foreignField": f, "as": "x"}}])[0]["x"])
    walked = lambda c, f: len(one([{"$graphLookup": {"from": c, "startWith": "$ids", "connectFromField": "q", "connectToField": f, "as": "x"}}])[0]["x"])
    def views():
        for i in range(1500, 0, -1): d.command("create", f"V{i}", viewOn="o", pipeline=[{"$lookup": {"from": f"V{i - 1}", "pipeline": [], "as": "a"}}, {"$unwind": "$a"}])
        return one([], "V1500")
    def ands(n):
        pre, size = [], 12
        for _ in range(n): pre.append(i32(size + 19) + b"\4$and\0" + i32(size + 8) + b"\3" + b"0\0"); size += 19
        return b"".join(reversed(pre)) + doc(el(16, "a", i32(1))) + b"\0\0" * n
    def words(v):
        c = d[f"tx{v}"]; c.create_index([("a", "text")], textIndexVersion=v)
        c.insert_one(raw(el(16, "_id", i32(1)), el(2, "a", i32(5) + b"Caf\xe9\0"))); c.insert_one({"_id": 2, "a": "cafe"}); c.delete_one({"_id": 1})
        return [x["_id"] for x in c.find({"$text": {"$search": "cafe"}})]
    def newest():
        # what is stored must still be read after a restart, also by a server alone
        d.command("create", "cv", viewOn="c", pipeline=[{"$match": {"$expr": {"$lt": ["$t", "$$CLUSTER_TIME"]}}}]); d.command("create", "cc", validator={"$expr": {"$lt": ["$t", "$$CLUSTER_TIME"]}})
        s.stop(15); s.start(); primary(port); r = [len(list(client().t.cv.find())), answer(lambda: client().t.cc.insert_one({"t": Timestamp(4_000_000_000, 1)}))]
        had = s.flags; s.stop(15); s.flags = tuple(f for f in had if f not in ("--replSet", "r")); s.start(); r.append(client().t.c.count_documents({})); s.stop(15); s.flags = had; s.start(); primary(port); return r
    fuse = lambda n, w: one([{"$rankFusion": {"input": {"pipelines": {f"p{i:0>98}": [{"$sort": {"a": 1}}] for i in range(n)}}, "combination": {"weights": {f"{w}{i:0>98}": 1 for i in range(n)}}}}], "c", maxTimeMS=3000)
    find = lambda f, **k: len(list(d.c.find(f, **k)))
    Q = {
        # values of a list in any order
        "in a list from high to low": (lambda: find({"$expr": {"$in": ["$a", desc]}}), 9), "joined by _id": (lambda: joined("c", "_id"), 9), "joined by an index": (lambda: joined("g", "a"), 9),
        "walked by an index": (lambda: walked("g", "a"), 9), "walked by _id": (lambda: walked("g", "_id"), 9), "walked over a view": (lambda: walked("gv", "a"), 9),
        # depth
        "views on views": (views, None), "explained filter": (lambda: d.command({"explain": {"update": "c", "updates": [Binary(b"q\0" + ands(100_000) + b"\0", 3)]}}), None), "alternatives": (lambda: find({"s": {"$regex": "(?|" * 10_900}}), None),
        "thirty joins": (lambda: len(one([x for _ in range(30) for x in ({"$lookup": {"from": "o", "pipeline": [], "as": "a"}}, {"$unwind": "$a"})])), 1),
        # time that grew with the square of the size, or faster
        "a million fields": (lambda: d.command({"hello": 1, **many(1_000_000, None)}), ...), "a field twice among many": (lambda: send(port, doc(el(16, "hello", i32(1)), *[el(10, f"k{i}") for i in range(100)], el(10, "k5"), admin))["code"], 40413),
        "30000 accumulators": (lambda: len(one([{"$group": {"_id": None, **many(30_000, {"$top": {"output": 1, "sortBy": {"a": 1}}})}}], "c")[0]), 30_001), "140000 fields": (lambda: len(one([{"$replaceWith": many(140_000, None)}])[0]), 140_000),
        "1500 ranks": (lambda: fuse(1500, "w"), None), "three ranks": (lambda: len(fuse(3, "p")), 9), "a million nears": (lambda: find(raw(el(3, "a", doc(*[el(4, "$near", doc())] * 1_000_000))), max_time_ms=5000), None),
        "looks behind": (lambda: find({"s": {"$regex": "(?<=(?1))" + "".join("(" + f"(?{i + 1})" * 4 + ")" for i in range(1, 29)) + "()"}}, max_time_ms=5000), ...),
        "word boundaries": (lambda: get({"$regexMatch": {"input": "ы" * 400_000, "regex": r"(*UCP)\b\d"}}), False), "infinite bucket": (lambda: len(one([{"$bucketAuto": {"groupBy": {"$literal": 1.7e308}, "buckets": 1, "granularity": "POWERSOF2"}}], maxTimeMS=5000)), ...),
        "a date of errors": (lambda: get({"$dateFromString": {"dateString": "\x01" * 15_000_000}}), None),
        # what was stored could not be read again
        "text that is not UTF-8, version 1": (lambda: words(1), [2]), "text that is not UTF-8, version 2": (lambda: words(2), [2]), "$$CLUSTER_TIME stored": (newest, [9, 121, 9]),
    }
    cases(Q, lambda f: f(), s)
    s.end()

# ---- messages ----

def wire():
    s = Server(port); c = client()
    # columns within columns
    n, size, sizes = 300_000, 5, []
    for _ in range(n): sizes.append((size + 16, size + 3)); size += 16
    b = b"".join(i32(a) + b"\5a\0" + i32(k) + b"\7\3\0" for a, k in reversed(sizes)) + doc() + b"\0\0" * n
    r = send(port, doc(el(16, "ping", i32(1)), el(3, "x", b), admin)); check(r and r["ok"] == 0, f"columns within columns: {r}")
    # a session's id given twice
    c.d.c.insert_many([{} for _ in range(10)]); session = c.start_session(); cursor = c.d.c.find(batch_size=1, session=session); next(cursor)
    for first in el(10, "id"), el(16, "id", i32(1)):
        l = doc(first, el(5, "id", binary_(uuid.uuid4().bytes, 4)), el(5, "uid", binary_(hashlib.sha256(b"").digest(), 0)))
        r = send(port, doc(el(4, "killAllSessionsByPattern", doc(el(3, "0", doc(el(3, "lsid", l))))), admin)); check(r and r.get("code") == 40413, r)
    check(answer(lambda: bool(next(cursor))) is True, "cursors after that"); check(c.admin.command("serverStatus")["ok"] == 1, "the status after that")
    # a difference that makes arrays longer at every level
    a, l = [], {"a": True, "l": 1 << 24}
    for _ in range(14): a, l = [a], {"a": True, "l": 1 << 24, "s0": l}
    c.d.e.insert_one({"_id": 1, "a": a}); change = lambda x: c.admin.command({"applyOps": [{"op": "u", "ns": "d.e", "o2": {"_id": 1}, "o": {"$v": 2, "diff": {"sa": x}}}]})
    check(answer(lambda: change(l)) == 10334 and s.peak() < 700, f"a long array in a difference: {s.peak()} MB"); change({"a": True, "l": 3}); check(c.d.e.find_one()["a"][1:] == [None, None], "a longer array")
    s.end()
    # bytes behind the end of an encrypted connection
    d = certificate(); s = Server(port, *encrypted("requireTLS", d), "--threads", "2"); x = ssl._create_unverified_context(); ends = []
    for _ in range(8):
        k = socket.create_connection(("127.0.0.1", port), 5); i, o = ssl.MemoryBIO(), ssl.MemoryBIO(); t = x.wrap_bio(i, o)
        while True:
            try: t.do_handshake(); break
            except ssl.SSLWantReadError: k.sendall(o.read()); i.write(k.recv(65536))
        k.sendall(o.read())
        try: t.unwrap()
        except ssl.SSLWantReadError: pass
        k.sendall(o.read() + b"\x17\x03\x03\0\x20" + bytes(32)); ends.append(k)
    time.sleep(.3); check(answer(lambda: client(tls=True, tlsAllowInvalidCertificates=True).admin.command("ping")["ok"]) == 1, "others are held up by who goes on after the end")
    s.end(); shutil.rmtree(d)

# ---- long messages and replies, which leave the network thread ----

class Sealed:
    """An encrypted connection that takes everything to send at once, and sends it while it waits for replies."""
    def __init__(self, k):
        self.k, self.i, self.o, self.rest = k, ssl.MemoryBIO(), ssl.MemoryBIO(), b""; self.t = ssl._create_unverified_context().wrap_bio(self.i, self.o)
        self.until(self.t.do_handshake)
    def until(self, f):
        while True:
            try: return f()
            except ssl.SSLWantReadError: pass
            except ssl.SSLZeroReturnError: return b""
            finally: self.rest += self.o.read()
            r, w, _ = select.select([self.k], [self.k] if self.rest else [], [], 60)
            if not r and not w: raise TimeoutError
            if w: self.k.setblocking(False); n = self.k.send(self.rest[:1 << 16]); self.k.setblocking(True); self.rest = self.rest[n:]
            if r:
                x = self.k.recv(1 << 18)
                if not x: return b""
                self.i.write(x)
    def sendall(self, b): self.t.write(b); self.rest += self.o.read()
    def recv(self, n): return self.until(lambda: self.t.read(n))
    def close(self): self.k.close()

def packers():
    """How messages may be compressed: number: (compress, decompress to n bytes). snappy and zstd only where their libraries are."""
    v, size, room = {2: (lambda b: zlib.compress(b, 1), lambda b, n: zlib.decompress(b))}, ctypes.c_size_t, ctypes.create_string_buffer
    if name := ctypes.util.find_library("snappy"):
        y = ctypes.CDLL(name); y.snappy_max_compressed_length.restype = size
        def run(f, b, n): o, m = room(max(n, 1)), size(n); r = f(b, size(len(b)), o, ctypes.byref(m)); return o.raw[:m.value] if r == 0 else b""
        v[1] = lambda b: run(y.snappy_compress, b, y.snappy_max_compressed_length(size(len(b)))), lambda b, n: run(y.snappy_uncompress, b, n)
    if name := ctypes.util.find_library("zstd"):
        z = ctypes.CDLL(name); z.ZSTD_compress.restype = z.ZSTD_decompress.restype = z.ZSTD_compressBound.restype = size
        def pack(b): n = z.ZSTD_compressBound(size(len(b))); o = room(n); m = z.ZSTD_compress(o, size(n), b, size(len(b)), 1); return o.raw[:m]
        def unpack(b, n): o = room(max(n, 1)); m = z.ZSTD_decompress(o, size(n), b, size(len(b))); return o.raw[:m] if m <= n else b""
        v[3] = pack, unpack
    return v

def replies():
    keys, kinds = certificate(), packers(); s = Server(port, "--threads", "1", *encrypted("allowTLS", keys)); t = client().t; R = random.Random(5)
    docs = [{"_id": i, "x": R.randbytes(300).hex() + "e" * 400} for i in range(12_000)]; t.c.insert_many(docs)
    def message(cmd, n, packed, flags=0):
        b = struct.pack("<IB", flags, 0) + bson.encode({**cmd, "$db": "t"})
        if packed: kind = 2 if packed is True else packed; z = kinds[kind][0](b); return struct.pack("<iiiiiiB", 25 + len(z), n, 0, 2012, 2013, len(b), kind) + z
        return struct.pack("<iiii", 16 + len(b), n, 0, 2013) + b
    def exactly(k, n):
        b = bytearray()
        while len(b) < n:
            x = k.recv(min(n - len(b), 1 << 20))
            if not x: raise EOFError
            b += x
        return bytes(b)
    def reply(k):
        """Which message it answers, how it was compressed, whether more follow, and the document."""
        kind = 0; size, _, to, op = struct.unpack("<iiii", exactly(k, 16)); b = exactly(k, size - 16)
        if op == 2012: n = struct.unpack("<i", b[4:8])[0]; kind = b[8]; b = kinds[kind][1](b[9:], n); check(len(b) == n, f"{len(b)} bytes, not {n}")
        return to, kind, bool(b[0] & 2), bson.decode(b[5:])
    connect = lambda sealed=False: (Sealed if sealed else lambda k: k)(socket.create_connection(("127.0.0.1", port), 60))
    def opened(n):
        with connect() as k: k.sendall(message({"find": "c", "batchSize": n}, 1, False)); return reply(k)[3]["cursor"]["id"]
    # whatever a client sends without waiting is answered in that order, wherever it runs
    for turn in range(24):
        k, plan, out, have, name = connect(turn % 2), [], [], 0, f"n{turn}"; at = {opened(1): 1 for _ in range(3)}
        for n in range(1, 60):
            what, packed = R.choice(["ping", "ping", "count", "one", "many", "many", "silent", "find", "more", "more"]), R.choice([0, 0, 0, *kinds])
            if what in ("one", "many", "silent"):
                m = 1 if what == "one" else R.choice([2, 900, 1500, 4000]); pad = "p" * R.choice([0, 300]); have += m
                out.append(message({"insert": name, "documents": [{"_id": have - i, "p": pad} for i in range(m)], **({"writeConcern": {"w": 0}} if what == "silent" else {})}, n, packed, 2 * (what == "silent")))
                if what != "silent": plan.append((n, packed, lambda d, m=m: d.get("n") == m))
            elif what == "find":
                m = R.choice([3, 400, 3000]); out.append(message({"find": "c", "batchSize": m, "singleBatch": True}, n, packed)); plan.append((n, packed, lambda d, m=m: d["cursor"]["firstBatch"] == docs[:m]))
            elif what == "more" and (c := R.choice(list(at))) and at[c] < len(docs):
                m = R.choice([5, 700, 6000, 0]); a = at[c]; most = len(docs) - a; at[c] = a + min(m or most, most)
                out.append(message({"getMore": c, "collection": "c", **({"batchSize": m} if m else {})}, n, packed)); plan.append((n, packed, lambda d, a=a, b=at[c]: d["cursor"]["nextBatch"] == docs[a:b]))
            elif what == "count": out.append(message({"count": name}, n, packed)); plan.append((n, packed, lambda d, m=have: d.get("n") == m))
            else: out.append(message({"ping": 1}, n, packed)); plan.append((n, packed, lambda d: d == {"ok": 1}))
        th = threading.Thread(target=lambda: turn % 2 or k.sendall(b"".join(out))); th.start()
        if turn % 2: k.sendall(b"".join(out))
        for n, packed, right in plan:
            to, was, _, d = reply(k); check(to == n and was == packed and right(d), f"message {n} of turn {turn}: answer to {to}, compressed: {was}, {str(d)[:150]}")
            if to != n: break
        th.join(); k.close()
    # a cursor that sends its batches unasked
    for packed, sealed in [(k, x) for k in (0, *kinds) for x in (False, True)]:
        k, c, got, last = connect(sealed), opened(1), docs[:1], 1; k.sendall(message({"getMore": c, "collection": "c", "batchSize": 3000}, 1, packed, 1 << 16)); more = True
        while more: _, _, more, d = reply(k); got += d["cursor"]["nextBatch"]
        check(got == docs and d["cursor"]["id"] == 0, f"an exhaust cursor gave {len(got)} documents"); k.close()
    # nobody waits for the long commands of others, though there is one network thread
    fresh, many = iter(range(1 << 30)), [{"_id": i} for i in range(20_000)]; t.l.insert_one({})
    for name, cmd in {"a compressed batch": lambda: {"getMore": opened(1), "collection": "c"}, "a large insert": lambda: {"insert": "l", "documents": [{"_id": next(fresh)} for _ in range(100_000)]}}.items():
        first = 0
        for _ in range(5):
            a, b, m = connect(), connect(), message(cmd(), 1, name != "a large insert"); a.sendall(m); time.sleep(.01); b.sendall(message({"ping": 1}, 1, False)); reply(b)
            a.setblocking(False)
            try: a.recv(1, socket.MSG_PEEK)
            except BlockingIOError: first += 1
            a.settimeout(60); check(reply(a)[3]["ok"] == 1, name); a.close(); b.close()
        check(first >= 3, f"{name} held up a ping {5 - first} times of 5")
    # clients that leave in the middle, before the answer or during it
    for i in range(60):
        k = connect(); k.sendall(message({"getMore": opened(1), "collection": "c"}, 1, bool(i % 2)) if i % 3 else message({"insert": "g", "documents": many}, 1, bool(i % 2)))
        if i % 4: k.recv(1000)
        k.close()
    end = time.time() + 20
    while (n := client().admin.command("serverStatus")["connections"]["current"]) > 20 and time.time() < end: time.sleep(.1)
    check(n <= 20, f"{n} connections are left")
    # many that ask for as much as there is and read nothing of it: others get their long replies all the same
    big = t.big; big.insert_many([{"_id": i, "x": R.randbytes(1 << 19).hex()} for i in range(20)]); slow = []
    def asks(k, coll):
        k.sendall(message({"find": coll, "batchSize": 1}, 1, False)); id = reply(k)[3]["cursor"]["id"]; k.sendall(message({"getMore": id, "collection": coll}, 2, False)); return k
    for i in range(3 * os.cpu_count() + 4): slow.append(asks(connect(i % 2), "big")); time.sleep(.05)
    time.sleep(.5); k = asks(connect(), "c"); k.settimeout(10)
    try: got = len(reply(k)[3]["cursor"]["nextBatch"])
    except OSError as e: got = repr(e)
    check(got == len(docs) - 1, f"a long reply beside clients that read nothing: {got}")
    # and those that begin to read get all of it
    for x in slow[-2:]: check(len(reply(x)[3]["cursor"]["nextBatch"]) == 15, "a long reply that was read late")
    for x in slow: x.close()
    # a cursor can be ended while a batch is being made
    heavy = [{"$match": {"$expr": {"$gte": [{"$sum": {"$map": {"input": {"$range": [0, 1000]}, "in": "$$this"}}}, 0]}}}]
    k, x = connect(), client(); k.sendall(message({"aggregate": "c", "pipeline": heavy, "cursor": {"batchSize": 1}}, 1, False)); id = reply(k)[3]["cursor"]["id"]
    k.sendall(message({"getMore": id, "collection": "c", "batchSize": 11_000}, 2, False)); time.sleep(.1)
    r = x.t.command({"killCursors": "c", "cursors": [bson.Int64(id)]}); check(r["cursorsKilled"] == [id], f"ending a cursor in use: {r}")
    r = reply(k)[3]; check(r["ok"] == 0 and r["code"] == 11601, f"a batch of a cursor that was ended: {str(r)[:200]}")
    r = answer(lambda: x.t.command({"getMore": bson.Int64(id), "collection": "c"})); check(r == 43, f"a cursor that was ended: {str(r)[:200]}")
    s.end(); shutil.rmtree(keys)

# ---- rights ----

def rights():
    s = Server(port, "--auth"); client().admin.command("createUser", "root", pwd="pw", roles=["root"]); r = client(user="root")
    r.shop.o.insert_one({"_id": 1}); r.admin.command("createUser", "dba", pwd="pw", roles=["dbAdminAnyDatabase"]); dba = client(user="dba")
    ops = lambda op: {"applyOps": [{"op": op, "ns": "shop.o", "o2": {"_id": 1}, "o": {"$set": {"paid": True}}}]}
    for op in "u", "xi": check(answer(lambda: dba.admin.command(ops(op))) == 13, f"applyOps {op} without the right to write")
    check(r.shop.o.find_one() == {"_id": 1}, "unchanged"); r.admin.command(ops("xi")); check(r.shop.o.find_one()["paid"], "root may")
    r.app.command("createUser", "owner", pwd="pw", roles=["dbOwner"]); o = client(user="owner", src="app"); r.app.command("createUser", "one", pwd="pw", roles=[])
    secret = r.app.command({"usersInfo": "one", "showCredentials": True})["users"][0]["credentials"]
    def bring(who, roles, privileges=None):
        kind, name = ("Users", "user") if privileges is None else ("Roles", "role"); r.app.tmp.drop()
        r.app.tmp.insert_one({"_id": "app.new", name: "new", "db": "app", "roles": roles, **({"credentials": secret} if privileges is None else {"privileges": privileges})})
        return answer(lambda: who.admin.command({"_mergeAuthzCollections": 1, f"temp{kind}Collection": "app.tmp", "db": "app", "drop": False})["ok"])
    root, everything = [{"role": "root", "db": "admin"}], [{"resource": {"anyResource": True}, "actions": ["anyAction"]}]
    check(bring(o, root) == 13, "a user made root"); check(bring(o, [], everything) == 13, "a role with every right"); check(bring(o, root, []) == 13, "a role with the role root")
    check(bring(o, [{"role": "read", "db": "app"}]) == 1, "a user with roles that may be given"); check(bring(o, [], [{"resource": {"db": "app", "collection": "x"}, "actions": ["find"]}]) == 1, "a role of the own database"); check(bring(r, root) == 1, "root may give all")
    r.other.t.insert_one({"a": 1}); check(answer(lambda: o.admin.command({"_mergeAuthzCollections": 1, "tempUsersCollection": "other.t", "db": "app", "drop": False})) == 13, "a collection that may not be read")
    s.end()

# ---- a replica set ----

def set_():
    s = member(port, "r"); c = client(); d = c.d
    # a rename must not show in what was there before
    d.a.insert_one({"_id": "a"}); d.b.insert_one({"_id": "b"}); d.y.insert_one({"_id": "y"}); d.old.insert_one({"_id": "old"}); d.src.insert_one({"_id": "new"})
    with c.start_session(snapshot=True) as snap, c.start_session() as t:
        t.start_transaction(); list(d.y.find(session=t)); list(d.y.find(session=snap))
        c.admin.command("renameCollection", "d.a", to="d.b", dropTarget=True); list(d.src.aggregate([{"$out": "old"}])); c.admin.command("renameCollection", "d.src", to="d.fresh")
        for n, x in ("transaction", t), ("snapshot", snap):
            for name, want in ("b", ["b"]), ("old", ["old"]), ("fresh", []): got = answer(lambda: [x_["_id"] for x_ in d[name].find(session=x)]); check(got in (want, 246), f"{name} in a {n} from before a rename: {got}")
        t.abort_transaction()
    check([x["_id"] for x in d.b.find()] == ["a"], "after the rename")
    # a change stream goes on inside a large transaction
    d.c.insert_one({"_id": 0}); w = d.c.watch()
    for k in range(3):
        with c.start_session() as t:
            t.start_transaction()
            for i in range(20): d.c.insert_one({"_id": f"{k}.{i}", "x": "a" * (1 << 20)}, session=t)
            t.commit_transaction()
    d.c.insert_one({"_id": "end"}); events = [next(w) for _ in range(61)]; ids = [e["documentKey"]["_id"] for e in events]; w.close()
    for at in 0, 2, 15, 18, 19, 30, 59:
        with d.c.watch(resume_after=events[at]["_id"]) as w: got = [next(w)["documentKey"]["_id"] for _ in range(60 - at)]
        check(got == ids[at + 1:], f"resumed after event {at}")
    log = c.local["oplog.rs"]; stamps = lambda q, way=1: [x["ts"] for x in log.find(q, {"ts": 1}).sort("$natural", way)]; every = stamps({})
    check(all(stamps({"ts": {"$gt": t}}) == every[i + 1:] for i, t in enumerate(every)), "the log after each of its entries"); check(stamps({}, -1) == every[::-1], "the log backwards")
    for i in range(400): d.e.insert_one({"i": i})
    whole = list(log.find())[::-1]
    for n in 1, 2, 17, 18, 273, 274, 500: check(list(log.find().sort("$natural", -1).limit(n)) == whole[:n], f"the last {n} entries of the log")
    # numbers of other types, and too large ones
    for x in 1, None, True, "x": answer(lambda: c.admin.command({"replSetHeartbeat": "r", "fromId": 0, "term": 0, "electionTime": Timestamp(1, 1), "electionDate": x}))
    for x in {"replSetStepDown": 2**62, "force": True}, {"replSetStepDown": 2**63 - 1, "force": True}: check(answer(lambda: c.admin.command(x)) == 2, x)
    time.sleep(1.2); check(answer(lambda: d.c.insert_one({}).acknowledged) is True, "still the primary")
    c.admin.command({"replSetStepDown": 1, "force": True}); check(answer(lambda: c.admin.command({"replSetFreeze": 2**62})) == 2, "frozen for ever")
    s.end()

# ---- a cluster ----

def cluster():
    config, a, b = member(port, "config", "--configsvr", gb=3), member(port + 1, "a", "--shardsvr"), member(port + 2, "b", "--shardsvr")
    routers = [Server(port + i, "--configdb", f"config/127.0.0.1:{port}", data=False) for i in (3, 4)]; r, q = client(port + 3), client(port + 4)
    for i, n in enumerate("ab"): r.admin.command("addShard", f"{n}/127.0.0.1:{port + 1 + i}")
    c = r.app.c
    # a router that has not heard that a database was dropped
    for name, f in {"insert": lambda: c.insert_many([{"_id": i} for i in range(3)]), "upsert": lambda: c.update_one({"_id": 1}, {"$set": {"a": 1}}, upsert=True), "findAndModify": lambda: c.find_one_and_update({"_id": 1}, {"$set": {"a": 1}}, upsert=True), "create": lambda: r.app.create_collection("c"), "createIndexes": lambda: c.create_index("z")}.items():
        c.insert_one({}); q.drop_database("app"); got = answer(f); n = c.count_documents({}); check(not isinstance(got, (int, str)) or name == "createIndexes" and got == "z_1", f"{name} after a drop: {got}")
        check(n == {"insert": 3, "upsert": 1, "findAndModify": 1}.get(name, 0) and q.app.list_collection_names() == ["c"], f"{name} after a drop: {n} documents"); q.drop_database("app"); r.drop_database("app")
    # documents go from shard to shard while the collection gets another key
    r.admin.command("shardCollection", "app.c", key={"k": 1}); r.admin.command("split", "app.c", middle={"k": 0}); r.admin.command("moveChunk", "app.c", find={"k": 5}, to="b" if client(port).config.chunks.find_one()["shard"] == "a" else "a")
    n, stop, moved, unsure = 60_000, [False], {}, set()
    for i in range(0, n, 5000): c.insert_many([{"_id": j, "k": -1 if j % 2 else 1, "z": j % 977, "x": "a" * 300} for j in range(i, i + 5000)], ordered=False)
    def move(me):
        mine, R = client(port + 3 + me % 2).app.c, random.Random(me)
        while not stop[0]:
            i = R.randrange(n // 4) * 4 + me; k = moved.get(i, -1 if i % 2 else 1)
            try: moved[i] = -k if mine.update_one({"_id": i, "k": k}, {"$set": {"k": -k}}).modified_count else k
            except PyMongoError: unsure.add(i)
    th = [threading.Thread(target=move, args=(i,)) for i in range(4)]; [t.start() for t in th]; late = threading.Timer(.7, lambda: stop.__setitem__(0, True)); late.start()
    got = answer(lambda: r.admin.command("reshardCollection", "app.c", key={"z": 1}, numInitialChunks=4)["ok"]); late.cancel(); stop[0] = True; [t.join() for t in th]; have = {x["_id"]: x["k"] for x in c.find({}, {"k": 1})}
    check(got == 1, f"resharding under load: {got}"); check(len(have) == n and all(have[i] == k for i, k in moved.items() if i not in unsure), f"{len(have)} of {n} documents after resharding, {len(moved)} moved meanwhile")
    for x in -1, 0, 2_000_000_000, 2.5: check(answer(lambda: r.admin.command("reshardCollection", "app.c", key={"_id": "hashed"}, numInitialChunks=x)) == 2, f"{x} chunks")
    # a database and one of its collections move at the same time
    r.admin.command("enableSharding", "two", primaryShard="a"); c = r.two.c; sure = []; stop[0] = False
    for i in range(60): c.insert_many([{"_id": -i * 1000 - j - 1, "x": "a" * 1000} for j in range(1000)])
    def write():
        w, i = client(port + 4).two.get_collection("c", write_concern=WriteConcern("majority", j=True)), 0
        while not stop[0]:
            i += 1; time.sleep(.003)
            if not isinstance(answer(lambda: w.insert_one({"_id": i})), (int, str)): sure.append(i)
    w = threading.Thread(target=write); w.start(); got = {}
    def move_(name, cmd): got[name] = answer(lambda: client(port + 3).admin.command(cmd)["ok"])
    th = [threading.Thread(target=move_, args=x) for x in (("collection", {"moveCollection": "two.c", "toShard": "b"}), ("database", {"movePrimary": "two", "to": "b"}))]
    for t in th: t.start(); time.sleep(.3)
    [t.join() for t in th]; time.sleep(.3); stop[0] = True; w.join(); have = {x["_id"] for x in c.find({}, {"_id": 1})}
    check(got == {"collection": 1, "database": 1} and sure, f"{got}"); check(not set(sure) - have and len(have) >= 60_000 + len(sure), f"{len(set(sure) - have)} of {len(sure)} confirmed writes lost")
    # a drop that waits for a shard must not take what is written later
    r.admin.command("enableSharding", "three", primaryShard="a"); c = r.three.c; c.insert_one({"_id": "old"}); b.stop(); check(isinstance(answer(lambda: r.three.command("dropDatabase")), (int, str)), "a drop without one of the shards")
    got = answer(lambda: c.insert_one({"_id": 1})); b.start(); primary(port + 2); time.sleep(1.5); have = c.count_documents({"_id": 1}); check(have == 1 or got == 215, f"a write during a drop: {got}, then {have}")
    end = time.time() + 20
    while isinstance(got := answer(lambda: c.insert_one({"_id": 2})), int) and time.time() < end: time.sleep(.2)
    time.sleep(1); check(c.count_documents({"_id": 2}) == 1 and c.count_documents({"_id": "old"}) == 0, f"after the drop: {got}")
    for s in [*routers, b, a, config]: s.end()

S = {"script": script, "query": query, "wire": wire, "replies": replies, "rights": rights, "set": set_, "cluster": cluster}
if unknown := [w for w in wanted if w not in S]: sys.exit(f"no such section: {unknown}; there are {list(S)}")
for name, f in S.items():
    if wanted and name not in wanted: continue
    before, t = (bad, done), time.time(); servers.clear()
    try: f()
    except Exception as e:
        import traceback; check(False, f"{name}: {e!r:.200} " + traceback.format_exc()[-500:])
    for s in servers:
        if s.alive(): s.stop()
    print(f"{name}: {done - before[1]} checks, {bad - before[0]} failed, {time.time() - t:.0f} s", flush=True)
sys.exit(bad > 0)
