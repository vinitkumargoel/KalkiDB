"""What drivers do below their API, sent byte by byte to both servers: odd messages, handshakes, sessions, repeated writes, transactions, time limits.
usage: probes.py <port of MongoDB> <port of KalkiDB> [part of a name]     prints what differs; -v prints everything"""
import datetime as dt, re, socket, struct, sys, time, uuid, zlib
import bson
from bson import Binary, Decimal128, Int64, ObjectId, Timestamp
from bson.codec_options import CodecOptions

OPT = CodecOptions(document_class=dict)


class Conn:
    def __init__(self, port):
        self.s = socket.create_connection(("127.0.0.1", port)); self.s.settimeout(6); self.n = 0

    def raw(self, b):
        self.s.sendall(b)

    def pack(self, cmd, flags=0, seqs=(), op=2013, extra=b""):
        self.n += 1
        b = struct.pack("<IB", flags, 0) + (cmd if isinstance(cmd, bytes) else bson.encode(cmd))
        for name, docs in seqs:
            x = name.encode() + b"\0" + b"".join(map(bson.encode, docs))
            b += b"\1" + struct.pack("<i", 4 + len(x)) + x
        b += extra
        return struct.pack("<iiii", 16 + len(b), self.n, 0, op) + b

    def take(self, n):
        b = b""
        while len(b) < n:
            d = self.s.recv(n - len(b))
            if not d:
                raise EOFError
            b += d
        return b

    def read(self):
        size, rid, to, op = struct.unpack("<iiii", self.take(16))
        b = self.take(size - 16)
        if op == 2012:
            real, un, how = struct.unpack("<iiB", b[:9])
            b = zlib.decompress(b[9:]) if how == 2 else b[9:]
            self.compressed = how
            op = real
        if op == 1:
            return {"OP_REPLY": struct.unpack("<iqii", b[:20])[0], "doc": bson.decode(b[20:], OPT)}
        f = struct.unpack("<I", b[:4])[0]
        d = bson.decode(b[5:], OPT)
        if f:
            d["(flags)"] = f
        d["(to)"] = to - self.n
        return d

    def ask(self, cmd, **k):
        try:
            self.raw(self.pack(cmd, **k))
            return self.read()
        except EOFError:
            return "closed"
        except (TimeoutError, socket.timeout):
            return "no answer"
        except OSError as e:
            return "closed"


CASES = []


def case(f):
    CASES.append(f)
    return f


ID = lambda i: {"id": Binary(uuid.UUID(int=i).bytes, 4)}
SEQ = [1000]


def fresh():
    SEQ[0] += 1
    return ID(int(time.time()) * 100000 + SEQ[0])


# ---- messages ----
@case
def pipelined(c, new):
    c.raw(b"".join(c.pack({"ping": 1, "$db": "admin", "comment": i}) if i % 3 else c.pack({"nope": i, "$db": "admin"}) for i in range(20)))
    return [c.read() for _ in range(20)]


@case
def byte_by_byte(c, new):
    for x in c.pack({"insert": "b", "$db": "p"}, seqs=[("documents", [{"_id": 1}, {"_id": 2}])]):
        c.raw(bytes([x]))
    return c.read()


@case
def sections(c, new):
    d = [{"_id": 1}]
    yield "two of the same", new().ask({"insert": "s", "$db": "p"}, seqs=[("documents", d), ("documents", [{"_id": 2}])])
    yield "also in the body", new().ask({"insert": "s", "documents": d, "$db": "p"}, seqs=[("documents", d)])
    yield "unknown name", new().ask({"insert": "s", "$db": "p"}, seqs=[("documents", d), ("others", d)])
    yield "empty", new().ask({"insert": "s", "$db": "p"}, seqs=[("documents", [])])
    yield "no body", new().ask(b"", flags=0)
    x = new(); b = bson.encode({"ping": 1, "$db": "admin"})
    yield "two bodies", x.ask(b, extra=b"\0" + b)
    x = new()
    yield "unknown kind", x.ask(b, extra=b"\7" + b)
    x = new()
    yield "body after the sequence", x.ask({"ping": 1, "$db": "admin"}, seqs=[("documents", d)], extra=b"")
    for name, cmd, s in (("update", {"update": "s", "$db": "p"}, "updates"), ("delete", {"delete": "s", "$db": "p"}, "deletes")):
        yield name, new().ask(cmd, seqs=[(s, [{"q": {"_id": 1}, "u": {"a": 1}} if name == "update" else {"q": {}, "limit": 0}])])


@case
def lengths(c, new):
    for n in (0, 15, 16, 20, 48000001, -1, 2**31 - 1):
        x = new(); x.raw(struct.pack("<iiii", n, 1, 0, 2013) + b"\0" * 5)
        try:
            yield n, x.read()
        except Exception as e:
            yield n, type(e).__name__
    for op in (2002, 2010, 2006, 2005, 1000, 7):
        yield f"opcode {op}", new().ask({"ping": 1, "$db": "admin"}, op=op)


@case
def flags(c, new):
    for f in (1, 4, 1 << 15, 1 << 16, 1 << 17, 1 << 30):
        yield f, new().ask({"ping": 1, "$db": "admin"}, flags=f)
    x = new(); x.raw(x.pack({"insert": "w0", "documents": [{"_id": 1}], "writeConcern": {"w": 0}, "$db": "p"}, flags=2))
    yield "more to come", x.ask({"count": "w0", "$db": "p"})
    x = new(); x.raw(x.pack({"nope": 1, "$db": "p"}, flags=2))
    yield "an error nobody hears", x.ask({"ping": 1, "$db": "admin"})
    x = new(); x.raw(x.pack({"insert": "w0", "documents": [{"_id": 1}], "$db": "p"}, flags=2))
    yield "acknowledged and more to come", x.ask({"ping": 1, "$db": "admin"})


@case
def compressed(c, new):
    x = new()
    yield "hello", {k: v for k, v in x.ask({"hello": 1, "compression": ["zlib", "nope", "zstd", "snappy"], "$db": "admin"}).items() if k == "compression"}
    body = c.pack({"ping": 1, "$db": "admin"})[16:]
    def send(x, how, un, data, real=2013):
        b = struct.pack("<iiB", real, un, how) + data
        x.raw(struct.pack("<iiii", 16 + len(b), 5, 0, 2012) + b)
        try:
            r = x.read()
            return {**r, "how": getattr(x, "compressed", None)}
        except Exception as e:
            return type(e).__name__
    yield "zlib", send(x, 2, len(body), zlib.compress(body))
    yield "none", send(new(), 0, len(body), body)
    yield "zlib without hello", send(new(), 2, len(body), zlib.compress(body))
    yield "wrong size", send(new(), 2, len(body) - 1, zlib.compress(body))
    yield "larger size", send(new(), 2, len(body) + 1, zlib.compress(body))
    yield "huge size", send(new(), 2, 2**31 - 1, zlib.compress(body))
    yield "negative size", send(new(), 2, -5, zlib.compress(body))
    yield "unknown", send(new(), 9, len(body), body)
    yield "garbage", send(new(), 2, len(body), b"garbage")
    yield "snappy garbage", send(new(), 1, len(body), b"\xff\xff\xff\xff\xff")
    yield "zstd garbage", send(new(), 3, len(body), b"\x28\xb5\x2f\xfd\0")


@case
def exhaust(c, new):
    c.ask({"insert": "ex", "documents": [{"_id": i} for i in range(10)], "$db": "p"})
    r = c.ask({"find": "ex", "batchSize": 2, "$db": "p"})
    i = r["cursor"]["id"]
    c.raw(c.pack({"getMore": i, "collection": "ex", "batchSize": 3, "$db": "p"}, flags=1 << 16))
    out = [c.read()]
    while out[-1].get("(flags)", 0) & 2:
        out.append(c.read())
    return [[len(x["cursor"]["nextBatch"]), x["cursor"]["id"] != 0, x.get("(flags)")] for x in out] + [c.ask({"ping": 1, "$db": "admin"})]


@case
def exhaust_hello(c, new):
    r = c.ask({"hello": 1, "$db": "admin"})
    c.raw(c.pack({"hello": 1, "topologyVersion": r["topologyVersion"], "maxAwaitTimeMS": 150, "$db": "admin"}, flags=1 << 16))
    t = time.time(); a = [c.read().get("(flags)") for _ in range(3)]
    return a, round(time.time() - t, 1)


@case
def bad_bson(c, new):
    good = bson.encode({"insert": "bb", "documents": [{"_id": 1, "s": "abcdef", "b": True}], "$db": "p"})
    for name, x in (("not utf-8", good.replace(b"abcdef", b"abc\xffef")), ("bool of 2", good.replace(b"\x08b\0\1", b"\x08b\0\2")), ("string length", good.replace(struct.pack("<i", 7) + b"abcdef", struct.pack("<i", 9) + b"abcdef")), ("no end", good[:-1] + b"\1"), ("short length", struct.pack("<i", len(good) - 3) + good[4:]), ("unknown type", good.replace(b"\x08b\0\1", b"\x55b\0\1"))):
        yield name, new().ask(x)
    deep = {"a": 1}
    for _ in range(190):
        deep = {"a": deep}
    yield "190 deep", new().ask({"insert": "bb", "documents": [deep], "$db": "p"})
    yield "dup keys", new().ask(bson.encode({"insert": "bb", "documents": [{"_id": 7, "ab": 1, "ac": 2}], "$db": "p"}).replace(b"ac\0", b"ab\0"))
    yield "command twice", new().ask(b"".join([good[:4], good[4:]]).replace(b"$db", b"$db"))


# ---- fields every command may have ----
@case
def generic(c, new):
    P = {"ping": 1, "$db": "admin"}
    F = {"find": "g", "$db": "p"}
    for name, d in {
        "no db": {"ping": 1}, "db of a number": {"ping": 1, "$db": 5}, "empty db": {"ping": 1, "$db": ""}, "db with a dot": {"find": "a", "$db": "a.b"}, "db with a space": {"find": "a", "$db": "a b"}, "long db": {"find": "a", "$db": "x" * 64}, "db twice in other case": {"insert": "a", "documents": [{}], "$db": "P"},
        "empty command": {}, "only db": {"$db": "admin"}, "unknown field": {**P, "zzz": 1}, "unknown $ field": {**P, "$zzz": 1}, "find unknown $": {**F, "$zzz": 1}, "lsid of a number": {**P, "lsid": 5}, "lsid empty": {**P, "lsid": {}}, "lsid wrong subtype": {**P, "lsid": {"id": Binary(b"1" * 16, 0)}}, "lsid short": {**P, "lsid": {"id": Binary(b"123", 4)}}, "lsid extra": {**P, "lsid": {**ID(5), "x": 1}}, "lsid uid": {**P, "lsid": {**ID(5), "uid": Binary(b"1" * 32, 0)}},
        "txnNumber alone": {"insert": "g", "documents": [{}], "txnNumber": Int64(1), "$db": "p"}, "txnNumber int": {"insert": "g", "documents": [{"_id": 0}], "txnNumber": 1, "lsid": ID(6), "$db": "p"}, "txnNumber negative": {"insert": "g", "documents": [{}], "txnNumber": Int64(-1), "lsid": ID(6), "$db": "p"}, "txnNumber on a read": {**F, "txnNumber": Int64(1), "lsid": ID(7)}, "txnNumber on ping": {**P, "txnNumber": Int64(1), "lsid": ID(8)},
        "readConcern empty": {**F, "readConcern": {}}, "readConcern bad": {**F, "readConcern": {"level": "strong"}}, "readConcern unknown": {**F, "readConcern": {"x": 1}}, "readConcern of a text": {**F, "readConcern": "local"}, "readConcern on insert": {"insert": "g", "documents": [{"_id": 90}], "readConcern": {"level": "majority"}, "$db": "p"}, "available": {**F, "readConcern": {"level": "available"}}, "afterClusterTime 0": {**F, "readConcern": {"afterClusterTime": Timestamp(0, 0)}}, "afterClusterTime far": {**F, "readConcern": {"afterClusterTime": Timestamp(4000000000, 1)}}, "atClusterTime without snapshot": {**F, "readConcern": {"atClusterTime": Timestamp(5, 1)}}, "atClusterTime old": {**F, "readConcern": {"level": "snapshot", "atClusterTime": Timestamp(5, 1)}}, "atClusterTime future": {**F, "readConcern": {"level": "snapshot", "atClusterTime": Timestamp(4000000000, 1)}}, "both times": {**F, "readConcern": {"level": "snapshot", "atClusterTime": Timestamp(5, 1), "afterClusterTime": Timestamp(5, 1)}},
        "$clusterTime far": {**P, "$clusterTime": {"clusterTime": Timestamp(4000000000, 1), "signature": {"hash": Binary(b"\0" * 20, 0), "keyId": Int64(0)}}}, "$clusterTime no signature": {**P, "$clusterTime": {"clusterTime": Timestamp(5, 1)}}, "$clusterTime number": {**P, "$clusterTime": 5}, "$clusterTime wrong": {**P, "$clusterTime": {"clusterTime": 5}},
        "readPreference bad": {**F, "$readPreference": {"mode": "best"}}, "readPreference text": {**F, "$readPreference": "secondary"}, "readPreference tags on primary": {**F, "$readPreference": {"mode": "primary", "tags": [{"a": "b"}]}}, "readPreference stale": {**F, "$readPreference": {"mode": "secondary", "maxStalenessSeconds": 5}}, "hedge": {**F, "$readPreference": {"mode": "secondary", "hedge": {"enabled": True}}},
        "maxTimeMS -1": {**F, "maxTimeMS": -1}, "maxTimeMS big": {**F, "maxTimeMS": Int64(2**31)}, "maxTimeMS 1.5": {**F, "maxTimeMS": 1.5}, "maxTimeMS text": {**F, "maxTimeMS": "1"}, "maxTimeMS null": {**F, "maxTimeMS": None}, "maxTimeMSOpOnly": {**F, "maxTimeMSOpOnly": 5},
        "w bad": {"insert": "g", "documents": [{"_id": 91}], "writeConcern": {"w": "all"}, "$db": "p"}, "w 5": {"insert": "g", "documents": [{"_id": 92}], "writeConcern": {"w": 5}, "$db": "p"}, "w -1": {"insert": "g", "documents": [{"_id": 93}], "writeConcern": {"w": -1}, "$db": "p"}, "w 51": {"insert": "g", "documents": [{"_id": 94}], "writeConcern": {"w": 51}, "$db": "p"}, "w tags": {"insert": "g", "documents": [{"_id": 95}], "writeConcern": {"w": {"dc": 1}}, "$db": "p"}, "w float": {"insert": "g", "documents": [{"_id": 96}], "writeConcern": {"w": 1.7}, "$db": "p"}, "wtimeout text": {"insert": "g", "documents": [{"_id": 97}], "writeConcern": {"w": 1, "wtimeout": "a"}, "$db": "p"}, "writeConcern on find": {**F, "writeConcern": {"w": 1}}, "j and fsync": {"insert": "g", "documents": [{"_id": 98}], "writeConcern": {"w": 1, "j": True, "fsync": True}, "$db": "p"}, "w0 and j": {"insert": "g", "documents": [{"_id": 99}], "writeConcern": {"w": 0, "j": True}, "$db": "p"}, "writeConcern unknown": {"insert": "g", "documents": [{"_id": 100}], "writeConcern": {"q": 1}, "$db": "p"}, "writeConcern number": {"insert": "g", "documents": [{"_id": 101}], "writeConcern": 1, "$db": "p"},
        "api 1": {**P, "apiVersion": "1"}, "api 2": {**P, "apiVersion": "2"}, "api number": {**P, "apiVersion": 1}, "strict without version": {**P, "apiStrict": True}, "strict distinct": {"distinct": "g", "key": "a", "$db": "p", "apiVersion": "1", "apiStrict": True}, "strict count": {"count": "g", "$db": "p", "apiVersion": "1", "apiStrict": True}, "strict text": {**F, "filter": {"$text": {"$search": "a"}}, "apiVersion": "1", "apiStrict": True}, "strict unknown stage": {"aggregate": "g", "pipeline": [{"$collStats": {"storageStats": {}}}], "cursor": {}, "$db": "p", "apiVersion": "1", "apiStrict": True}, "strict create sparse": {"createIndexes": "g", "indexes": [{"key": {"a": 1}, "name": "a", "sparse": True}], "$db": "p", "apiVersion": "1", "apiStrict": True}, "deprecated": {"mapReduce": "g", "map": "function(){}", "reduce": "function(){}", "out": {"inline": 1}, "$db": "p", "apiVersion": "1", "apiDeprecationErrors": True},
        "comment object": {**F, "comment": {"a": [1]}}, "isMaster slaveOk": {"isMaster": 1, "$db": "nope", "slaveOk": 1} and {"ping": 1, "slaveOk": True, "$db": "admin"}, "admin command elsewhere": {"replSetGetStatus": 1, "$db": "p"}, "help": {"find": "g", "help": True, "$db": "p"}, "case": {"Find": "g", "$db": "p"}, "impersonated": {**P, "$audit": {}}, "$queryOptions": {**F, "$queryOptions": {"$readPreference": {"mode": "primary"}}}, "$configServerState": {**P, "$configServerState": {}}, "$tenant": {**P, "$tenant": ObjectId()}, "databaseVersion": {**F, "databaseVersion": {}}, "shardVersion": {**F, "shardVersion": {}}, "txnRetryCounter": {**F, "txnRetryCounter": 0}, "stmtId": {"insert": "g", "documents": [{"_id": 102}], "stmtId": 0, "$db": "p"}, "mayBypassWriteBlocking": {**P, "mayBypassWriteBlocking": True}, "rawData": {**F, "rawData": True}, "requestId": {**P, "clientOperationKey": Binary(b"1" * 16, 4)},
    }.items():
        yield name, new().ask(d)


@case
def handshake(c, new):
    H = lambda **k: {"hello": 1, "$db": "admin", **k}
    M = {"driver": {"name": "d", "version": "1"}, "os": {"type": "x"}}
    s = lambda r: r if not isinstance(r, dict) or not r.get("ok") else sorted(k for k in r if k not in ("(to)",))
    yield "plain", s(new().ask(H()))
    x = new()
    yield "metadata", s(x.ask(H(client=M)))
    yield "metadata again", s(x.ask(H(client=M)))
    x = new(); x.ask({"ping": 1, "$db": "admin"})
    yield "metadata late", s(x.ask(H(client=M)))
    for name, m in (("large", {**M, "application": {"name": "x" * 600}}), ("long name", {**M, "application": {"name": "x" * 129}}), ("no driver", {"os": {"type": "x"}}), ("no os", {"driver": M["driver"]}), ("driver text", {"driver": 1, "os": {"type": "x"}}), ("no os type", {**M, "os": {}}), ("number", 5), ("driver no version", {"driver": {"name": "a"}, "os": {"type": "x"}}), ("mongos", {**M, "mongos": {"host": "a", "client": "b", "version": "c"}})):
        yield name, s(new().ask(H(client=m)))
    yield "load balanced", s(new().ask(H(loadBalanced=True)))
    yield "backpressure", s(new().ask(H(backpressure=True)))
    yield "awaitable without version", s(new().ask(H(maxAwaitTimeMS=100)))
    yield "version without await", s(new().ask(H(topologyVersion={"processId": ObjectId(), "counter": Int64(0)})))
    yield "awaitable, other process", s(new().ask(H(topologyVersion={"processId": ObjectId(), "counter": Int64(0)}, maxAwaitTimeMS=100)))
    yield "await negative", s(new().ask(H(topologyVersion={"processId": ObjectId(), "counter": Int64(0)}, maxAwaitTimeMS=-1)))
    r = c.ask(H()); tv = r["topologyVersion"]
    yield "newer counter", s(new().ask(H(topologyVersion={**tv, "counter": Int64(tv["counter"] + 5)}, maxAwaitTimeMS=100)))
    yield "supported mechs", {k: v for k, v in new().ask(H(saslSupportedMechs="admin.nobody")).items() if k.startswith("sasl")}
    yield "supported mechs bad", s(new().ask(H(saslSupportedMechs="nobody")))
    yield "speculative", s(new().ask(H(speculativeAuthenticate={"saslStart": 1, "mechanism": "SCRAM-SHA-256", "payload": b"n,,n=a,r=b", "db": "admin"})))
    yield "legacy isMaster", s(new().ask({"isMaster": 1, "helloOk": True, "$db": "admin"}))
    yield "isMaster on another db", s(new().ask({"ismaster": 1, "$db": "food"}))
    q = bson.encode({"isMaster": 1, "helloOk": True}); x = new(); b = struct.pack("<i", 4) + b"admin.$cmd\0" + struct.pack("<ii", 0, -1) + q
    x.raw(struct.pack("<iiii", 16 + len(b), 1, 0, 2004) + b)
    yield "OP_QUERY isMaster", sorted(x.read()["doc"])
    for what, cmd in (("ping", {"ping": 1}), ("find", {"find": "a"})):
        x = new(); b = struct.pack("<i", 4) + b"admin.$cmd\0" + struct.pack("<ii", 0, -1) + bson.encode(cmd); x.raw(struct.pack("<iiii", 16 + len(b), 1, 0, 2004) + b)
        try:
            yield "OP_QUERY " + what, x.read()
        except EOFError:
            yield "OP_QUERY " + what, "closed"
    x = new(); b = struct.pack("<i", 4) + b"p.g\0" + struct.pack("<ii", 0, 0) + bson.encode({}); x.raw(struct.pack("<iiii", 16 + len(b), 1, 0, 2004) + b)
    try:
        yield "OP_QUERY of a collection", x.read()
    except EOFError:
        yield "OP_QUERY of a collection", "closed"


# ---- writes sent twice ----
@case
def retries(c, new):
    db = {"$db": "p"}
    def I(s, n, docs, **k): return c.ask({"insert": "r", "documents": docs, "lsid": s, "txnNumber": Int64(n), **k, **db})
    c.ask({"drop": "r", **db}); s = fresh()
    yield "insert", I(s, 1, [{"_id": 1}])
    yield "again", I(s, 1, [{"_id": 1}])
    yield "same number, other command", c.ask({"update": "r", "updates": [{"q": {"_id": 1}, "u": {"$inc": {"n": 1}}}], "lsid": s, "txnNumber": Int64(1), **db})
    yield "same number, findAndModify", c.ask({"findAndModify": "r", "query": {"_id": 1}, "update": {"$inc": {"n": 1}}, "lsid": s, "txnNumber": Int64(1), **db})
    yield "same number, more documents", I(s, 1, [{"_id": 1}, {"_id": 2}])
    yield "older", I(s, 0, [{"_id": 5}])
    yield "bulk with an error", I(s, 2, [{"_id": 10}, {"_id": 1}, {"_id": 11}], ordered=False)
    yield "that again", I(s, 2, [{"_id": 10}, {"_id": 1}, {"_id": 11}], ordered=False)
    yield "that again, once the error is gone", (c.ask({"delete": "r", "deletes": [{"q": {"_id": 1}, "limit": 1}], **db}), I(s, 2, [{"_id": 10}, {"_id": 1}, {"_id": 11}], ordered=False))
    yield "stmtId", I(s, 3, [{"_id": 20}, {"_id": 21}], stmtId=5)
    yield "stmtId again", I(s, 3, [{"_id": 20}, {"_id": 21}], stmtId=5)
    yield "stmtIds", I(s, 3, [{"_id": 22}, {"_id": 23}], stmtIds=[7, 9])
    yield "stmtIds overlap", I(s, 3, [{"_id": 23}, {"_id": 24}], stmtIds=[9, 10])
    yield "stmtIds count", I(s, 3, [{"_id": 25}], stmtIds=[11, 12])
    yield "both", I(s, 3, [{"_id": 25}], stmtIds=[11], stmtId=2)
    f = {"findAndModify": "r", "query": {"_id": 20}, "update": {"$inc": {"n": 1}}, "new": True, "lsid": s, "txnNumber": Int64(4), **db}
    yield "findAndModify", c.ask(f); yield "again ", c.ask(f)
    yield "asked otherwise", c.ask({**f, "new": False})
    yield "as a removal", c.ask({**f, "remove": True, "update": None} if False else {k: v for k, v in {**f, "remove": True}.items() if k not in ("update", "new")})
    f = {"findAndModify": "r", "query": {"_id": 99}, "update": {"$set": {"n": 1}}, "upsert": True, "lsid": s, "txnNumber": Int64(5), **db}
    yield "upsert", c.ask(f); yield "upsert again", c.ask(f)
    f = {"findAndModify": "r", "query": {"_id": 99}, "remove": True, "fields": {"n": 1}, "lsid": s, "txnNumber": Int64(6), **db}
    yield "remove", c.ask(f); yield "remove again", c.ask(f)
    yield "remove, other fields", c.ask({**f, "fields": {"_id": 1}})
    f = {"findAndModify": "r", "query": {"_id": 12345}, "remove": True, "lsid": s, "txnNumber": Int64(7), **db}
    yield "remove nothing", c.ask(f); c.ask({"insert": "r", "documents": [{"_id": 12345}], **db})
    yield "remove nothing again", c.ask(f)
    u = {"update": "r", "updates": [{"q": {"_id": 20}, "u": {"$inc": {"m": 1}}}, {"q": {"_id": 500}, "u": {"$set": {"a": 1}}, "upsert": True}], "lsid": s, "txnNumber": Int64(8), **db}
    yield "updates", c.ask(u); yield "updates again", c.ask(u)
    yield "multi", c.ask({"update": "r", "updates": [{"q": {}, "u": {"$inc": {"m": 1}}, "multi": True}], "lsid": s, "txnNumber": Int64(9), **db})
    yield "delete many", c.ask({"delete": "r", "deletes": [{"q": {"_id": 3}, "limit": 0}], "lsid": s, "txnNumber": Int64(10), **db})
    b = {"bulkWrite": 1, "ops": [{"insert": 0, "document": {"_id": 700}}, {"update": 0, "filter": {"_id": 700}, "updateMods": {"$inc": {"k": 1}}}, {"delete": 1, "filter": {"_id": 1}}], "nsInfo": [{"ns": "p.r"}, {"ns": "p.other"}], "lsid": s, "txnNumber": Int64(11), "$db": "admin"}
    yield "bulkWrite", c.ask(b); yield "bulkWrite again", c.ask(b)
    yield "a drop in between", (c.ask({"drop": "r", **db}), c.ask(b))
    yield "insert after the drop", I(s, 11, [{"_id": 1}])
    yield "ended", (c.ask({"endSessions": [s], "$db": "admin"}), I(s, 11, [{"_id": 1}]))
    yield "without a session", c.ask({"insert": "r", "documents": [{"_id": 1}], "stmtId": 1, **db})
    yield "createIndexes", c.ask({"createIndexes": "r", "indexes": [{"key": {"a": 1}, "name": "a"}], "lsid": s, "txnNumber": Int64(12), **db})
    yield "aggregate out", c.ask({"aggregate": "r", "pipeline": [{"$out": "o"}], "cursor": {}, "lsid": s, "txnNumber": Int64(13), **db})


# ---- transactions, statement by statement ----
@case
def transactions(c, new):
    db = {"$db": "t"}
    c.ask({"dropDatabase": 1, **db}); c.ask({"insert": "a", "documents": [{"_id": i} for i in range(5)], **db})
    def T(s, n, cmd, **k): return {**cmd, "lsid": s, "txnNumber": Int64(n), "autocommit": False, **k, "$db": k.get("$db", "t")}
    start = {"startTransaction": True}; ins = lambda i: {"insert": "a", "documents": [{"_id": i}]}
    commit, abort = {"commitTransaction": 1}, {"abortTransaction": 1}; A = {"$db": "admin"}
    s = fresh()
    yield "commit of none", c.ask(T(s, 1, commit, **A)); yield "abort of none", c.ask(T(s, 1, abort, **A)); yield "go on with none", c.ask(T(s, 1, ins(10)))
    yield "begin", c.ask(T(s, 2, ins(10), **start)); yield "begin again", c.ask(T(s, 2, ins(11), **start)); yield "after that", c.ask(T(s, 2, commit, **A))
    s = fresh()
    yield "startTransaction false", c.ask(T(s, 1, ins(12), startTransaction=False)); yield "autocommit true", c.ask({**T(s, 1, ins(12), **start), "autocommit": True}); yield "no autocommit", c.ask({k: v for k, v in T(s, 1, ins(12), **start).items() if k != "autocommit"}); yield "no number", c.ask({k: v for k, v in T(s, 1, ins(12), **start).items() if k != "txnNumber"})
    yield "commit in another db", c.ask(T(s, 1, ins(12), **start)) and c.ask(T(s, 1, commit)); yield "commit with start", c.ask(T(s, 1, commit, **A, **start))
    yield "commit empty", (c.ask(T(s, 3, {"find": "a"}, **start)), c.ask(T(s, 3, commit, **A)), c.ask(T(s, 3, commit, **A)), c.ask(T(s, 3, abort, **A)), c.ask(T(s, 3, {"find": "a"})))
    yield "abort twice", (c.ask(T(s, 4, ins(13), **start)), c.ask(T(s, 4, abort, **A)), c.ask(T(s, 4, abort, **A)), c.ask(T(s, 4, commit, **A)), c.ask(T(s, 4, ins(13))))
    yield "older number", c.ask(T(s, 2, ins(14), **start)); yield "same number again", c.ask(T(s, 4, ins(14), **start))
    yield "a write that may be repeated, in between", (c.ask(T(s, 5, ins(15), **start)), c.ask({**ins(16), "lsid": s, "txnNumber": Int64(5), "$db": "t"}), c.ask({**ins(16), "lsid": s, "txnNumber": Int64(6), "$db": "t"}), c.ask(T(s, 5, commit, **A)))
    yield "a duplicate ends it", (c.ask(T(s, 7, ins(0), **start)), c.ask(T(s, 7, ins(17))), c.ask(T(s, 7, commit, **A)))
    yield "a bad command ends it?", (c.ask(T(s, 8, ins(18), **start)), c.ask(T(s, 8, {"find": "a", "filter": {"$bad": 1}})), c.ask(T(s, 8, {"find": "a", "zzz": 1})), c.ask(T(s, 8, commit, **A)))
    n = 9
    for name, cmd in {"count": {"count": "a"}, "distinct": {"distinct": "a", "key": "_id"}, "aggregate": {"aggregate": "a", "pipeline": [], "cursor": {}}, "$out": {"aggregate": "a", "pipeline": [{"$out": "z"}], "cursor": {}}, "$merge": {"aggregate": "a", "pipeline": [{"$merge": "z"}], "cursor": {}}, "$collStats": {"aggregate": "a", "pipeline": [{"$collStats": {}}], "cursor": {}}, "$currentOp": {"aggregate": 1, "pipeline": [{"$currentOp": {}}], "cursor": {}, "$db": "admin"}, "$listSessions": {"aggregate": 1, "pipeline": [{"$listLocalSessions": {}}], "cursor": {}, "$db": "admin"}, "$changeStream": {"aggregate": "a", "pipeline": [{"$changeStream": {}}], "cursor": {}}, "$unionWith": {"aggregate": "a", "pipeline": [{"$unionWith": "nowhere"}], "cursor": {}}, "mapReduce": {"mapReduce": "a", "map": "function(){}", "reduce": "function(){}", "out": {"inline": 1}}, "listCollections": {"listCollections": 1}, "listIndexes": {"listIndexes": "a"}, "ping": {"ping": 1}, "hello": {"hello": 1}, "drop": {"drop": "a"}, "dropDatabase": {"dropDatabase": 1}, "renameCollection": {"renameCollection": "t.a", "to": "t.b", "$db": "admin"}, "create": {"create": f"n{int(time.time())}"}, "create that is there": {"create": "a"}, "createIndexes on data": {"createIndexes": "a", "indexes": [{"key": {"q": 1}, "name": "q"}]}, "createIndexes there": {"createIndexes": "a", "indexes": [{"key": {"_id": 1}, "name": "_id_"}]}, "collMod": {"collMod": "a"}, "insert into system": {"insert": "system.profile", "documents": [{}]}, "insert into config": {"insert": "x", "documents": [{}], "$db": "config"}, "read local": {"find": "oplog.rs", "limit": 1, "$db": "local"}, "read config": {"find": "transactions", "limit": 1, "$db": "config"}, "explain": {"explain": {"find": "a"}}, "bulkWrite": {"bulkWrite": 1, "ops": [{"insert": 0, "document": {"_id": 60}}], "nsInfo": [{"ns": "t.a"}], "$db": "admin"}, "killCursors": {"killCursors": "a", "cursors": [Int64(5)]}, "find tailable": {"find": "a", "tailable": True}, "find with readConcern": {"find": "a", "readConcern": {"level": "available"}}, "find linearizable": {"find": "a", "readConcern": {"level": "linearizable"}}, "find majority": {"find": "a", "readConcern": {"level": "majority"}}, "writeConcern": {**ins(61), "writeConcern": {"w": 1}}, "secondary": {"find": "a", "$readPreference": {"mode": "secondary"}}, "maxTimeMS": {"find": "a", "maxTimeMS": 1000}, "getLastError": {"getLastError": 1}, "validate": {"validate": "a"}, "prepare": {"prepareTransaction": 1, "$db": "admin"}, "comment": {"find": "a", "comment": 5}, "exact time": {"find": "a", "readConcern": {"level": "snapshot", "atClusterTime": Timestamp(5, 1)}}}.items():
        n += 1
        first = c.ask(T(s, n, {k: v for k, v in cmd.items() if k != "$db"}, **start, **({"$db": cmd["$db"]} if "$db" in cmd else {})))
        yield name, (first if name not in ("hello", "$currentOp", "$listSessions", "read local", "read config", "explain", "listCollections") or not first.get("ok") else "ok", c.ask(T(s, n, commit, **A)))
        n += 1
        c.ask(T(s, n, {"find": "a", "limit": 1}, **start))
        r = c.ask(T(s, n, {k: v for k, v in cmd.items() if k != "$db"}, **({"$db": cmd["$db"]} if "$db" in cmd else {})))
        yield name + ", second", (r if name not in ("hello", "$currentOp", "$listSessions", "read local", "read config", "explain", "listCollections") or not r.get("ok") else "ok", c.ask(T(s, n, commit, **A)))


@case
def transaction_cursors(c, new):
    db = {"$db": "tc"}; c.ask({"dropDatabase": 1, **db}); c.ask({"insert": "a", "documents": [{"_id": i} for i in range(9)], **db})
    s, s2 = fresh(), fresh(); t = {"lsid": s, "txnNumber": Int64(1), "autocommit": False}
    g = lambda i, **k: {"getMore": i, "collection": "a", "batchSize": 2, **k, **db}
    i = c.ask({"find": "a", "batchSize": 2, **t, "startTransaction": True, **db})["cursor"]["id"]
    yield "in it", c.ask(g(i, **t)); yield "outside", c.ask(g(i)); yield "in the session only", c.ask(g(i, lsid=s)); yield "in another session", c.ask(g(i, lsid=s2)); yield "wrong collection", c.ask({**g(i, **t), "collection": "b"}); yield "still", c.ask(g(i, **t))
    c.ask({"commitTransaction": 1, **t, "$db": "admin"}); yield "after commit", c.ask(g(i, **t)); yield "after commit, outside", c.ask(g(i, lsid=s))
    i = c.ask({"find": "a", "batchSize": 2, "lsid": s, **db})["cursor"]["id"]; t["txnNumber"] = Int64(2)
    yield "outer cursor in a transaction", c.ask({**g(i, **t), "startTransaction": True}); c.ask({"find": "a", **t, "startTransaction": True, **db}); yield "outer cursor, second", c.ask(g(i, **t)); yield "outer cursor, outside", c.ask(g(i, lsid=s))
    yield "no session's cursor in a session", c.ask(g(c.ask({"find": "a", "batchSize": 2, **db})["cursor"]["id"], lsid=s)); yield "kill", c.ask({"killCursors": "a", "cursors": [i], **db}); yield "kill in wrong collection", c.ask({"killCursors": "b", "cursors": [c.ask({"find": "a", "batchSize": 2, **db})["cursor"]["id"]], **db})
    i = c.ask({"find": "a", "batchSize": 2, "lsid": s2, **db})["cursor"]["id"]
    yield "session ended", (c.ask({"endSessions": [s2], "$db": "admin"}), c.ask(g(i, lsid=s2))); i = c.ask({"find": "a", "batchSize": 2, "lsid": s2, **db})["cursor"]["id"]
    yield "session killed", (c.ask({"killSessions": [s2], "$db": "admin"}), time.sleep(.2), c.ask(g(i, lsid=s2)))
    for name, x in (("batchSize 0", {"batchSize": 0}), ("negative", {"batchSize": -1}), ("maxTimeMS", {"maxTimeMS": 100}), ("term", {"term": Int64(1)}), ("unknown", {"zz": 1})):
        yield "getMore " + name, c.ask({**g(c.ask({"find": "a", "batchSize": 2, **db})["cursor"]["id"]), **x})
    yield "killed transaction", (c.ask({"find": "a", "lsid": s, "txnNumber": Int64(5), "autocommit": False, "startTransaction": True, **db}), c.ask({"killSessions": [s], "$db": "admin"}), time.sleep(.2), c.ask({"commitTransaction": 1, "lsid": s, "txnNumber": Int64(5), "autocommit": False, "$db": "admin"}))
    yield "refresh, start", (c.ask({"refreshSessions": [s], "$db": "admin"}), list(c.ask({"startSession": 1, "$db": "admin"})), c.ask({"endSessions": [], "$db": "admin"}), c.ask({"killAllSessions": [{"user": "a"}], "$db": "admin"}))


# ---- time limits ----
@case
def time_limits(c, new):
    db = {"$db": "tl"}; c.ask({"insert": "a", "documents": [{"_id": i} for i in range(200)], **db}); slow = {"$where": "var e = Date.now() + 20; while (Date.now() < e); return true"}; fn = {"$expr": {"$function": {"body": "function() { var e = Date.now() + 20; while (Date.now() < e); return true }", "args": [], "lang": "js"}}}
    for name, cmd in {"find": {"find": "a", "filter": slow}, "function": {"find": "a", "filter": fn}, "count": {"count": "a", "query": slow}, "distinct": {"distinct": "a", "key": "_id", "query": slow}, "aggregate": {"aggregate": "a", "pipeline": [{"$match": fn}], "cursor": {}}, "$group": {"aggregate": "a", "pipeline": [{"$match": fn}, {"$group": {"_id": 1}}], "cursor": {}}, "update": {"update": "a", "updates": [{"q": slow, "u": {"$set": {"x": 1}}, "multi": True}]}, "delete": {"delete": "a", "deletes": [{"q": {**slow, "_id": {"$gt": 1000}} if False else {"$and": [slow, {"zz": 1}]}, "limit": 0}]}, "findAndModify": {"findAndModify": "a", "query": {"$and": [slow, {"zz": 1}]}, "remove": True}, "mapReduce": {"mapReduce": "a", "map": "function() { var e = Date.now() + 20; while (Date.now() < e); emit(1, 1) }", "reduce": "function() { return 1 }", "out": {"inline": 1}}, "bulkWrite": {"bulkWrite": 1, "ops": [{"update": 0, "filter": slow, "updateMods": {"$set": {"x": 2}}, "multi": True}], "nsInfo": [{"ns": "tl.a"}], "$db": "admin"}, "explain": {"explain": {"find": "a", "filter": slow}, "verbosity": "executionStats"}}.items():
        x = new(); t = time.time(); r = x.ask({**db, **cmd, "maxTimeMS": 100} if name != "" else 0)
        yield name, (r, "late" if time.time() - t > 1.5 else "in time")
    i = c.ask({"find": "a", "batchSize": 1, "maxTimeMS": 100, **db})["cursor"]["id"]; time.sleep(.2)
    yield "idle time does not count", c.ask({"getMore": i, "collection": "a", "batchSize": 1, **db})
    i = c.ask({"find": "a", "filter": slow, "batchSize": 1, "maxTimeMS": 100, **db})["cursor"]["id"]
    yield "over batches", c.ask({"getMore": i, "collection": "a", **db})


def tidy(x):
    if isinstance(x, dict):
        return {k: tidy(v) for k, v in x.items() if k not in ("$clusterTime", "operationTime", "clusterTime", "atClusterTime", "topologyVersion", "electionId", "opTime", "localTime", "connectionId", "lastWrite", "me", "hosts", "primary", "expires", "wallTime")}
    if isinstance(x, (list, tuple)):
        return [tidy(v) for v in x]
    if isinstance(x, Int64):
        return f"{int(x)}L" if abs(int(x)) < 1 << 40 else "(long)"
    if isinstance(x, float):
        return repr(x)
    if isinstance(x, ObjectId):
        return "(oid)"
    if isinstance(x, str):
        return re.sub(r"[0-9a-f]{8}-[0-9a-f-]{27}|\b\d{9,}\b|127.0.0.1:\d+|Timestamp\([^)]*\)|\{ \"?\$timestamp.*?\} \}|[0-9a-f]{24}| - [A-Za-z0-9+/=]{44}[- ]*", "*", x)
    return x


def everything(port, want):
    out = {}
    for f in CASES:
        if want and want not in f.__name__:
            continue
        SEQ[0] = 1000
        r = f(Conn(port), lambda: Conn(port))
        if hasattr(r, "__next__"):
            while True:
                try:
                    k, v = next(r)
                    out[f"{f.__name__}: {k}"] = tidy(v)
                except StopIteration:
                    break
                except Exception as e:
                    out[f"{f.__name__}: broke off"] = repr(e)
                    break
        else:
            out[f.__name__] = tidy(r)
    return out


if __name__ == "__main__":
    a = [x for x in sys.argv[1:] if x != "-v"]
    m, k = (everything(int(p), a[2] if len(a) > 2 else "") for p in a[:2])
    n = 0
    for x in m:
        if m[x] != k.get(x):
            n += 1; print(f"## {x}\n   MongoDB: {str(m[x])[:700]}\n   KalkiDB: {str(k.get(x))[:700]}")
        elif "-v" in sys.argv:
            print(f"= {x}: {str(m[x])[:200]}")
    print(f"{n} of {len(m)} differ")
