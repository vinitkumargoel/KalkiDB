#!/usr/bin/env python3
"""Broken, hostile and unusual messages, sent to this server and to a real MongoDB.
usage: hostile.py [--only text] [--show] [--seconds 15] [--seed 1] [--binary target/release/kalkidb]

Every probe writes bytes to a new connection, then a ping on the same one. What comes back is compared: answers with their error
codes, an end of the connection, or silence. After each group both servers must still serve others. Some checks have a fixed
right answer instead, such as how much memory a stranger may make the server use. The last part changes good messages at random.
Prints one JSON object per check and exits with 1 if one fails."""
import argparse
import collections
import concurrent.futures
import contextlib
import datetime
import json
import os
import random
import re
import signal
import socket
import struct
import subprocess
import sys
import time
import zlib

import bson
from bson import Int64

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, os.path.join(HERE, "../harness"))
import servers

AREA, FEATURE = "Users and security", "Hostile and broken messages"
MAX = 48_000_000   # the longest message
PING = 0x7EA51DE   # the number of the ping that follows a probe
WAIT = .6          # seconds without anything after which a server counts as silent


# ---- writing messages

def head(size, op=2013, number=7, answer_to=0):
    return struct.pack("<iiii", size, number, answer_to, op)


def packed(body, op=2013, number=7, size=None):
    return head(16 + len(body) if size is None else size, op, number) + body


def doc(d):
    return d if isinstance(d, bytes) else bson.encode(d)


def section(d):
    return b"\0" + doc(d)


def sequence(name, *docs, size=None):
    body = (name if isinstance(name, bytes) else name.encode() + b"\0") + b"".join(map(doc, docs))
    return b"\x01" + struct.pack("<i", 4 + len(body) if size is None else size) + body


def msg(*sections, flags=0, number=7, size=None, tail=b""):
    parts = [section(s) if isinstance(s, dict) else s for s in sections]
    return packed(struct.pack("<I", flags) + b"".join(parts) + tail, number=number, size=size)


def crc32c(data):
    crc = 0xFFFFFFFF
    for b in data:
        crc ^= b
        for _ in range(8):
            crc = crc >> 1 ^ (0x82F63B78 if crc & 1 else 0)
    return crc ^ 0xFFFFFFFF


def summed(d, wrong=0):
    """A message with a checksum."""
    m = msg(d, flags=1, size=None)
    m = head(len(m) + 4) + m[16:]
    return m + struct.pack("<I", crc32c(m) ^ wrong)


def squeezed(inner, how=2, size=None, op=2013, data=None):
    """A compressed message."""
    data = {0: lambda b: b, 2: zlib.compress}.get(how, lambda b: b)(inner) if data is None else data
    return packed(struct.pack("<iiB", op, len(inner) if size is None else size, how) + data, op=2012)


def query(name, d, flags=0, skip=0, count=-1, more=b""):
    return packed(struct.pack("<I", flags) + name.encode() + b"\0" + struct.pack("<ii", skip, count) + doc(d) + more, op=2004)


def raw_doc(body, size=None, end=b"\0"):
    return struct.pack("<i", 4 + len(body) + len(end) if size is None else size) + body + end


def field(kind, name, value):
    return bytes([kind]) + (name if isinstance(name, bytes) else name.encode()) + b"\0" + value


def finding(value):
    """A find whose filter holds this raw field."""
    f = raw_doc(value)
    return msg(b"\0" + raw_doc(field(2, "find", b"\2\0\0\0c\0") + field(3, "filter", f) + field(2, "$db", b"\2\0\0\0t\0")))


def adding(value):
    """An insert whose document holds this raw field."""
    d = raw_doc(value)
    return msg({"insert": "junk", "$db": "t"}, sequence("documents", d))


# ---- reading what comes back

class Conn:
    def __init__(self, port, wait=WAIT):
        self.s = socket.create_connection(("127.0.0.1", port), 10)
        self.s.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
        self.s.settimeout(wait)
        self.rest = b""

    def close(self):
        self.s.close()

    def one(self):
        """The next message: its head and its body."""
        while len(self.rest) < 16 or len(self.rest) < struct.unpack("<i", self.rest[:4])[0]:
            got = self.s.recv(1 << 18)
            if not got:
                raise ConnectionError("cut in the middle of an answer" if self.rest else "closed")
            self.rest += got
        n, number, to, op = struct.unpack("<iiii", self.rest[:16])
        body, self.rest = self.rest[16:n], self.rest[n:]
        return to, op, body

    def ask(self, db, cmd):
        self.s.sendall(msg({**cmd, "$db": db}))
        return bson.decode(self.one()[2][5:])


LENIENT = bson.CodecOptions(unicode_decode_error_handler="replace")


def meaning(op, body):
    """What matters of an answer."""
    if op == 2012:
        return "compressed"
    d = body[5:] if op == 2013 else body[20:]
    if not d:
        return f"an answer without a document, flags {body[0]}"
    n = struct.unpack("<i", d[:4])[0]
    r = bson.decode(d[:n], codec_options=LENIENT)
    more = " with a checksum" if op == 2013 and body[0] & 1 and len(d) == n + 4 else "" if len(d) == n else f" and {len(d) - n} bytes more"
    if r.get("writeErrors"):
        return "write error " + str(r["writeErrors"][0].get("code")) + more
    return ("ok" if r.get("ok") == 1 else str(r.get("code", r.get("$err", "error without a code")))) + more


PINGING = msg({"ping": 1, "$db": "admin"}, number=PING)


def probe(port, data, sign=None, then=PINGING, wait=WAIT, end=False):
    """Writes data, then a ping. Gives what came back, as text. `end`: closes the writing half afterwards."""
    k, out = Conn(port, wait), []
    try:
        if sign:
            sign(k)
        try:
            for part in data if isinstance(data, list) else [data]:
                k.s.sendall(part)
            k.s.sendall(then)
            if end:
                k.s.shutdown(socket.SHUT_WR)
        except OSError:
            out.append("cut while sending")
        while len(out) < 20:
            to, op, body = k.one()
            if to == PING:
                return ", ".join(out + ["goes on"])
            out.append(meaning(op, body) + ("" if to == 7 else f" to {to}"))
        return ", ".join(out)
    except TimeoutError:
        return ", ".join(out + ["silent"])
    except (ConnectionError, OSError):
        out = [x for x in out if x != "cut while sending"]   # who notices first is chance
        return ", ".join(out + ["closed"])
    except Exception as e:   # an answer that is no message
        return ", ".join(out + [f"broken answer {type(e).__name__}"])
    finally:
        k.close()


# ---- the probes: name to bytes, in groups

G = collections.OrderedDict()
P = {"ping": 1, "$db": "admin"}
FIND = {"find": "c", "filter": {"a": 1}, "$db": "t"}
GOOD = msg(P)
N = len(GOOD)
STR = lambda b: struct.pack("<i", len(b)) + b

G["length"] = {f"length {n}": head(n) + GOOD[16:] for n in (0, 1, 4, 15, 16, 17, 20, 21, 25, -1, -N, -2**31, N - 1, N + 1, N + 4, MAX, MAX + 1, 2**27, 2**31 - 1)}
G["length"].update({"only half a head": GOOD[:9], "head without a body": GOOD[:16], "nothing": b"", "newlines": b"\n" * 40, "a web request": b"GET / HTTP/1.1\r\nHost: localhost\r\n\r\n",
                    "a secure shell": b"SSH-2.0-client\r\n", "another database": b"\x00\x00\x00\x08\x04\xd2\x16\x2f", "zeros": bytes(400), "all ones": b"\xff" * 400})
G["operation"] = {f"operation {n}": packed(GOOD[16:], op=n) for n in (0, 1, 2, 1000, 2001, 2002, 2003, 2004, 2005, 2006, 2007, 2008, 2009, 2010, 2011, 2012, 2014, 2015, 3000, -1, 2**31 - 1, -2**31)}
G["flags"] = {f"flag bit {b}": msg(P, flags=1 << b) for b in range(32)}
G["flags"].update({"checksum right": summed(P), "checksum wrong": summed(P, 1), "checksum announced only": msg(P, flags=1), "checksum not announced": msg(P, tail=b"\1\2\3\4"),
                   "no answer wanted": msg(P, flags=2), "no answer wanted, unknown command": msg({"nope": 1, "$db": "t"}, flags=2), "no answer wanted, wrong checksum": msg(P, flags=3, tail=b"\1\2\3\4"),
                   "streaming allowed": msg({"find": "c", "$db": "t"}, flags=1 << 16), "all flags": msg(P, flags=0xFFFFFFFF), "all optional flags": msg(P, flags=0xFFFF0000)})
G["request number"] = {f"number {n}": msg(P, number=n) for n in (0, 1, -1, 2**31 - 1, -2**31)}
INSERT = {"insert": "junk", "$db": "t"}
G["sections"] = {
    "none": msg(), "two bodies": msg(P, P), "a sequence alone": msg(sequence("documents", {"a": 1})), "a sequence before the body": msg(sequence("documents", {"a": 1}), INSERT),
    **{f"kind {k}": msg(bytes([k]) + doc(P)) for k in (2, 3, 4, 127, 255)}, **{f"kind {k} after the body": msg(P, bytes([k]) + doc(P)) for k in (2, 255)},
    "the same sequence twice": msg(INSERT, sequence("documents", {"a": 1}), sequence("documents", {"a": 2})), "in the body and as a sequence": msg({**INSERT, "documents": [{"a": 1}]}, sequence("documents", {"a": 2})),
    "an empty sequence": msg(INSERT, sequence("documents")), "a sequence that no command knows": msg(INSERT, sequence("documents", {"a": 1}), sequence("nope", {"a": 1})), "a sequence for a ping": msg(P, sequence("documents", {"a": 1})),
    "an empty name": msg(INSERT, sequence("", {"a": 1})), "a name with a dot": msg(INSERT, sequence("a.documents", {"a": 1})), "a sequence named $db": msg({"ping": 1}, sequence("$db", {"a": 1})), "a sequence named after the command": msg({"$db": "t"}, sequence("insert", {"a": 1})),
    "a name without an end": msg(INSERT, b"\1" + struct.pack("<i", 13) + b"documents"), "a name that is not text": msg(INSERT, sequence(b"\xff\xfe\0", {"a": 1})),
    **{f"sequence length {n}": msg(INSERT, sequence("documents", {"a": 1}, size=n)) for n in (-1, 0, 3, 4, 5, 14, 15, 25, 27, 1000, 2**31 - 1, -2**31)},
    "a document cut in a sequence": msg(INSERT, sequence("documents", doc({"a": 1})[:-2])), "a byte after the documents": msg(INSERT, sequence("documents", {"a": 1}, b"\0")),
    "a byte after the body": msg(P, tail=b"\0"), "three bytes after the body": msg(P, tail=b"\0\0\0"), "a kind without content": msg(P, b"\1"), "a body kind without content": msg(b"\0"),
    "100 empty sequences": msg(INSERT, *(sequence("s%d" % i) for i in range(100))),
}
D = doc(P)
G["documents"] = {
    **{f"document length {n}": msg(b"\0" + struct.pack("<i", n) + D[4:]) for n in (0, 1, 4, 5, len(D) - 1, len(D) + 1, -1, 2**31 - 1, -2**31)},
    "no end": msg(b"\0" + D[:-1] + b"\1"), "an empty document": msg({}), "only a database": msg({"$db": "admin"}), "an end in the middle": msg(b"\0" + raw_doc(field(16, "ping", b"\1\0\0\0") + b"\0" + field(2, "$db", STR(b"admin\0")))),
}
VALUES = {
    "double": (1, struct.pack("<d", 1)), "not a number": (1, struct.pack("<d", float("nan"))), "text": (2, STR(b"x\0")), "document": (3, doc({"b": 1})), "array": (4, doc({"0": 1})), "binary": (5, struct.pack("<iB", 2, 0) + b"xy"), "undefined": (6, b""), "id": (7, bytes(12)),
    "boolean": (8, b"\1"), "date": (9, bytes(8)), "null": (10, b""), "regular expression": (11, b"x\0i\0"), "pointer": (12, STR(b"x\0") + bytes(12)), "code": (13, STR(b"x\0")), "symbol": (14, STR(b"x\0")),
    "code with scope": (15, struct.pack("<i", 4 + 6 + 5) + STR(b"x\0") + doc({})), "int": (16, bytes(4)), "timestamp": (17, bytes(8)), "long": (18, bytes(8)), "decimal": (19, bytes(16)), "smallest": (255, b""), "largest": (127, b""),
    **{f"type {t}": (t, bytes(8)) for t in (20, 21, 32, 64, 126, 128, 200, 254)},
    "boolean 2": (8, b"\2"), "boolean 255": (8, b"\xff"), "text of length 0": (2, struct.pack("<i", 0)), "text of length -1": (2, struct.pack("<i", -1) + b"x\0"), "text of the greatest length": (2, struct.pack("<i", 2**31 - 1) + b"x\0"), "text without an end": (2, STR(b"xy")),
    "text with a zero inside": (2, STR(b"a\0b\0")), "text that is not UTF-8": (2, STR(b"\xff\xfe\0")), "text cut inside a letter": (2, STR(b"\xe2\x82\0")), "text of half a pair": (2, STR(b"\xed\xa0\x80\0")), "text written too long": (2, STR(b"\xc0\x80\0")), "text beyond unicode": (2, STR(b"\xf4\x90\x80\x80\0")),
    "document of length 0": (3, struct.pack("<i", 0)), "document of length 4": (3, struct.pack("<i", 4) + b"\0"), "document longer than its parent": (3, struct.pack("<i", 500) + doc({"b": 1})[4:]), "document without an end": (3, doc({"b": 1})[:-1] + b"\1"),
    "array with wrong names": (4, doc({"x": 1, "7": 2})), "array with the same names": (4, raw_doc(field(16, "0", bytes(4)) * 3)), "array without names": (4, raw_doc(field(16, "", bytes(4)) * 2)),
    "binary of length -1": (5, struct.pack("<iB", -1, 0)), "binary of the greatest length": (5, struct.pack("<iB", 2**31 - 1, 0) + b"xy"), "old binary": (5, struct.pack("<iBi", 6, 2, 2) + b"xy"), "old binary with a wrong inner length": (5, struct.pack("<iBi", 6, 2, 9) + b"xy"), "old binary that is too short": (5, struct.pack("<iB", 2, 2) + b"xy"),
    "UUID of 15 bytes": (5, struct.pack("<iB", 15, 4) + bytes(15)), "MD5 of 3 bytes": (5, struct.pack("<iB", 3, 5) + bytes(3)), "encrypted value that is empty": (5, struct.pack("<iB", 0, 6)), "column that is broken": (5, struct.pack("<iB", 3, 7) + b"\xff\xff\xff"), "vector that is broken": (5, struct.pack("<iB", 1, 9) + b"\xff"), "binary of kind 200": (5, struct.pack("<iB", 2, 200) + b"xy"),
    "regular expression without options": (11, b"x\0"), "regular expression that is broken": (11, b"(((\0\0"), "regular expression with options that do not exist": (11, b"x\0qz\0"), "regular expression with options out of order": (11, b"x\0xi\0"), "regular expression that is not UTF-8": (11, b"\xff\0\0"),
    "code with scope of length 0": (15, struct.pack("<i", 0) + STR(b"x\0") + doc({})), "code with scope of a wrong length": (15, struct.pack("<i", 99) + STR(b"x\0") + doc({})), "code with a broken scope": (15, struct.pack("<i", 15) + STR(b"x\0") + b"\xff\xff\xff\xff\0"),
    "decimal of all ones": (19, b"\xff" * 16), "date of the greatest value": (9, b"\xff" * 7 + b"\x7f"), "timestamp of all ones": (17, b"\xff" * 8), "nothing at all": (16, b""), "half an int": (16, b"\1\0"),
}
G["values in a filter"] = {k: finding(field(t, "a", v)) for k, (t, v) in VALUES.items()}
G["values in a document"] = {k: adding(field(t, "a", v)) for k, (t, v) in VALUES.items()}
G["values as an option"] = {k: msg(b"\0" + raw_doc(field(2, "find", STR(b"c\0")) + field(t, "limit", v) + field(2, "$db", STR(b"t\0")))) for k, (t, v) in VALUES.items()}
G["values as the database"] = {k: msg(b"\0" + raw_doc(field(16, "ping", b"\1\0\0\0") + field(t, "$db", v))) for k, (t, v) in VALUES.items()}
G["values as the collection"] = {k: msg(b"\0" + raw_doc(field(t, "find", v) + field(2, "$db", STR(b"t\0")))) for k, (t, v) in VALUES.items()}
NAMES = {"empty": b"", "not UTF-8": b"\xff\xfe", "a dollar": b"$x", "a dot": b"a.b", "a dot first": b".a", "a dot last": b"a.", "10,000 letters": b"x" * 10_000, "a newline": b"a\nb", "_id": b"_id"}
G["field names"] = {f"{k}, {where}": make(field(16, v, b"\1\0\0\0")) for k, v in NAMES.items() for where, make in (("in a filter", finding), ("in a document", adding))}
G["field names"].update({"the same twice in a document": adding(field(16, "a", bytes(4)) * 2), "the same twice in a filter": finding(field(16, "a", bytes(4)) * 2), "a name without an end": adding(b"\x10abc")})


def nested(depth, kind=3):
    """A field of documents or arrays inside each other."""
    name = b"a" if kind == 3 else b"0"
    sizes = [5 + n * (7 + len(name)) for n in range(depth, 0, -1)]
    return field(kind, "a", b"".join(struct.pack("<i", n) + bytes([kind]) + name + b"\0" for n in sizes) + doc({}) + b"\0" * depth)


for depth in (50, 99, 100, 101, 150, 170, 175, 178, 179, 180, 181, 199, 200, 201, 250, 1000, 10_000, 100_000):
    G.setdefault("depth", {}).update({f"{depth} documents in a filter": finding(nested(depth)), f"{depth} documents in a document": adding(nested(depth)), f"{depth} arrays in a document": adding(nested(depth, 4))})


def tower(depth, step, seed):
    """An expression of many levels, written by hand because the library refuses such depths."""
    v = seed
    for _ in range(depth):
        v = step(v)
    return v


def and_level(v):
    """{$and: [v]}, v a raw document."""
    return raw_doc(field(4, "$and", raw_doc(field(3, "0", v))))


def expr_level(v):
    """{$not: [v]}, v a raw document."""
    return raw_doc(field(4, "$not", raw_doc(field(3, "0", v))))


for depth in (30, 60, 80, 90, 95, 100, 120, 1000, 5000):
    G["depth"][f"{depth} times $and"] = msg(b"\0" + raw_doc(field(2, "find", STR(b"c\0")) + field(3, "filter", tower(depth, and_level, doc({"a": 1}))) + field(2, "$db", STR(b"t\0"))))
    G["depth"][f"{depth} times $not in an expression"] = msg(b"\0" + raw_doc(field(2, "find", STR(b"c\0")) + field(3, "filter", raw_doc(field(3, "$expr", tower(depth, expr_level, doc({"$not": ["$a"]}))))) + field(2, "$db", STR(b"t\0"))))
G["size"] = {
    "a document of 16 MB": adding(field(5, "a", struct.pack("<iB", 16 * 1024 * 1024 - 100, 0) + bytes(16 * 1024 * 1024 - 100))),
    "a document of exactly 16 MB": adding(field(5, "a", struct.pack("<iB", 16 * 1024 * 1024 - 22, 0) + bytes(16 * 1024 * 1024 - 22))),
    "a document of one byte more": adding(field(5, "a", struct.pack("<iB", 16 * 1024 * 1024 - 21, 0) + bytes(16 * 1024 * 1024 - 21))),
    "a document of 17 MB": adding(field(5, "a", struct.pack("<iB", 17 << 20, 0) + bytes(17 << 20))), "a filter of 17 MB": finding(field(5, "a", struct.pack("<iB", 17 << 20, 0) + bytes(17 << 20))),
    "100,000 documents": msg(INSERT, sequence("documents", *([{}] * 100_000))), "100,001 documents": msg(INSERT, sequence("documents", *([{}] * 100_001))),
    "100,000 fields": msg({"find": "c", "filter": {f"f{i}": 1 for i in range(100_000)}, "limit": 1, "$db": "t"}), "a list of 200,000 values": msg({"find": "c", "filter": {"a": {"$in": list(range(200_000))}}, "$db": "t"}),
    "a list of 50,000 conditions": msg({"find": "c", "filter": {"$or": [{"a": i} for i in range(50_000)]}, "$db": "t"}), "1,001 stages": msg({"aggregate": "c", "pipeline": [{"$skip": 1}] * 1001, "cursor": {}, "$db": "t"}),
    "a pattern of 40,000 letters": msg({"find": "c", "filter": {"a": {"$regex": "a" * 40_000}}, "$db": "t"}), "a pattern that takes for ever": msg({"find": "c", "filter": {"$expr": {"$regexMatch": {"input": "a" * 40 + "!", "regex": "^(a+)+$"}}}, "$db": "t"}),
    "a collection name of 300 letters": msg({"insert": "x" * 300, "documents": [{}], "$db": "t"}), "a database name of 64 letters": msg({"insert": "x", "documents": [{}], "$db": "d" * 64}), "a database name of 100,000 letters": msg({"ping": 1, "$db": "d" * 100_000}),
    "a command name of 100,000 letters": msg({"p" * 100_000: 1, "$db": "t"}), "an index name of 100,000 letters": msg({"createIndexes": "idx", "indexes": [{"key": {"a": 1}, "name": "n" * 100_000}], "$db": "t"}),
}
Q = {"isMaster": 1}
G["old messages"] = {
    "isMaster": query("admin.$cmd", Q), "ismaster": query("admin.$cmd", {"ismaster": 1}), "hello": query("admin.$cmd", {"hello": 1}), "isMaster in another database": query("t.$cmd", Q), "isMaster in config": query("config.$cmd", Q),
    "ping": query("admin.$cmd", {"ping": 1}), "find": query("t.$cmd", {"find": "c"}), "insert": query("t.$cmd", {"insert": "c", "documents": [{}]}), "saslStart": query("admin.$cmd", {"saslStart": 1, "mechanism": "SCRAM-SHA-256", "payload": b""}), "unknown command": query("admin.$cmd", {"nope": 1}),
    "a query of a collection": query("t.c", {"a": 1}), "without a collection": query("t", Q), "without a name": query("", Q), "a name with a dot last": query("t.", Q), "wrapped": query("admin.$cmd", {"$query": Q, "$readPreference": {"mode": "secondary"}}), "wrapped twice": query("admin.$cmd", {"query": Q}),
    "for one document": query("admin.$cmd", Q, count=1), "for two documents": query("admin.$cmd", Q, count=2), "for none": query("admin.$cmd", Q, count=0), "for -2 documents": query("admin.$cmd", Q, count=-2), "skipping one": query("admin.$cmd", Q, skip=1),
    "with chosen fields": query("admin.$cmd", Q, more=doc({"a": 1})), "with garbage behind": query("admin.$cmd", Q, more=b"\1\2\3"), "an empty document": query("admin.$cmd", {}), "a broken document": query("admin.$cmd", b"\xff\xff\xff\xff\0"), "no document": query("admin.$cmd", b""), "a name without an end": packed(b"\0\0\0\0admin", op=2004),
    **{f"with flag bit {b}": query("admin.$cmd", Q, flags=1 << b) for b in (0, 1, 2, 3, 4, 5, 6, 7, 8, 31)},
    "an old insert": packed(bytes(4) + b"t.c\0" + doc({"a": 1}), op=2002), "an old update": packed(bytes(4) + b"t.c\0" + bytes(4) + doc({}) + doc({"a": 1}), op=2001), "an old delete": packed(bytes(4) + b"t.c\0" + bytes(4) + doc({}), op=2006),
    "an old getMore": packed(bytes(4) + b"t.c\0" + struct.pack("<iq", 0, 5), op=2005), "an old way to end cursors": packed(bytes(4) + struct.pack("<iq", 1, 5), op=2007), "the oldest message": packed(b"hello\0", op=1000),
    "an answer instead of a question": packed(struct.pack("<iqii", 0, 0, 0, 1) + doc({"ok": 1}), op=1),
}
INNER = GOOD[16:]
G["compressed"] = {
    **{f"way {h}, not agreed": squeezed(INNER, h) for h in (0, 1, 2, 3, 4, 9, 255)}, "size too small": squeezed(INNER, 2, size=5), "size 0": squeezed(INNER, 2, size=0), "size -1": squeezed(INNER, 2, size=-1), "size too large": squeezed(INNER, 2, size=len(INNER) + 1),
    "size far too large": squeezed(INNER, 2, size=60_000), "size of the longest message": squeezed(INNER, 2, size=MAX), "size beyond it": squeezed(INNER, 2, size=MAX + 1), "greatest size": squeezed(INNER, 2, size=2**31 - 1), "uncompressed with a wrong size": squeezed(INNER, 0, size=5000),
    "noise": squeezed(INNER, 2, data=b"\xee" * 50), "nothing": squeezed(INNER, 2, data=b""), "cut short": squeezed(INNER, 2, data=zlib.compress(INNER)[:-6]), "garbage behind": squeezed(INNER, 2, data=zlib.compress(INNER) + b"garbage"),
    "compressed twice": squeezed(squeezed(INNER)[16:], 2, op=2012), "an old query": squeezed(query("admin.$cmd", Q)[16:], 2, op=2004), "unknown operation inside": squeezed(INNER, 2, op=77), "head cut short": packed(b"\xdd\7\0\0", op=2012), "no content": packed(b"", op=2012),
    "snappy noise": squeezed(INNER, 1, data=b"\xff" * 50), "zstandard noise": squeezed(INNER, 3, data=b"\x28\xb5\x2f\xfd" + b"\xff" * 50), "a broken document inside": squeezed(b"\0\0\0\0\0" + b"\x50\0\0\0\2", 2),
    "1 GB of zeros as 5000 bytes": squeezed(INNER, 2, size=5000, data=zlib.compress(bytes(1 << 26))), "48 MB of zeros": squeezed(bytes(MAX - 100), 2),
}
DBS = {"empty": "", "with a space": "a b", "with a dot": "a.b", "with a slash": "a/b", "with a backslash": "a\\b", "with a dollar": "$a", "with a quote": 'a"b', "with a star": "a*b", "capitals of admin": "ADMIN", "63 letters": "d" * 63, "64 letters": "e" * 64, "of other letters": "数据", "that climbs out": "../../etc", "$external": "$external", "with a colon": "a:b", "a newline": "a\nb"}
G["databases"] = {f"{verb}, {k}": msg({**c, "$db": v}) for k, v in DBS.items() for verb, c in (("ping", {"ping": 1}), ("find", {"find": "c"}), ("insert", {"insert": "c", "documents": [{}], "ordered": True}))}
COLLS = {"empty": "", "with a dollar": "a$b", "a dollar first": "$a", "a dot first": ".a", "a dot last": "a.", "two dots": "a..b", "system": "system.x", "system.users": "system.users", "that climbs out": "../../x", "with spaces": " a ", "of other letters": "数据", "with a slash": "a/b", "with a newline": "a\nb", "$cmd": "$cmd", "$cmd.aggregate": "$cmd.aggregate", "a byte of 7": "\x07"}
G["collections"] = {f"{verb}, {k}": msg({verb: v, **c, "$db": "names_" + verb}) for k, v in COLLS.items() for verb, c in (("find", {}), ("insert", {"documents": [{}]}), ("create", {}), ("drop", {}), ("count", {}))}
COMMON = {"no $db": {"ping": 1}, "$db first": {"$db": "admin", "ping": 1}, "$db alone twice": b"\0" + raw_doc(field(16, "ping", bytes(4)) + field(2, "$db", STR(b"admin\0")) * 2), "command twice": b"\0" + raw_doc(field(16, "ping", bytes(4)) * 2 + field(2, "$db", STR(b"admin\0"))),
          "two commands": {"ping": 1, "hello": 1, "$db": "admin"}, "in capitals": {"PING": 1, "$db": "admin"}, "an empty name": {"": 1, "$db": "admin"}, "a name of a dollar": {"$ping": 1, "$db": "admin"},
          **{f"{k}: {v!r}": {**P, k: v} for k, vs in {
              "maxTimeMS": [-1, 0, "x", 1.5, 2**31, Int64(2**62), None], "lsid": [1, {}, {"id": 1}, {"id": bson.Binary(bytes(15), 4)}, {"id": bson.Binary(bytes(16), 0)}, {"id": bson.Binary(bytes(16), 4), "x": 1}, {"id": bson.Binary(bytes(16), 4)}], "txnNumber": [1, Int64(1), Int64(-1), "x"], "autocommit": [True, False], "startTransaction": [True, False],
              "$readPreference": [1, {}, {"mode": "nope"}, {"mode": "primary"}, {"mode": "primary", "tags": [{"a": "b"}]}, {"mode": "nearest", "maxStalenessSeconds": 1}], "readConcern": [1, {}, {"level": "nope"}, {"level": "local"}, {"x": 1}], "writeConcern": [1, {}, {"w": 1}, {"w": -1}, {"w": 0}, {"w": "nope"}, {"w": 1, "j": "x"}, {"x": 1}],
              "apiVersion": ["1", "2", 1], "apiStrict": [True], "apiDeprecationErrors": [True], "comment": [1, {"a": 1}], "$clusterTime": [1, {}, {"clusterTime": bson.Timestamp(9, 9)}, {"clusterTime": bson.Timestamp(2**31, 9), "signature": {"hash": bytes(20), "keyId": Int64(0)}}], "$audit": [1, {}], "$client": [1, {}], "$configServerState": [1, {}], "$oplogQueryData": [1], "$replData": [1], "$tenant": [1, bson.ObjectId(bytes(12))],
              "$configTime": [1, bson.Timestamp(1, 1)], "$topologyTime": [1], "coordinator": [True], "shardVersion": [1, {}], "databaseVersion": [1, {}], "allowImplicitCollectionCreation": [1, False], "helloOk": [True], "help": [True, 1], "nope": [1], "$nope": [1], "serialization_context": [1], "tracking_info": [1], "rawData": [True, 1], "mayBypassWriteBlocking": [True, 1], "$traceCtx": [1], "maxTimeMSOpOnly": [1, -1, "x"], "impersonatedUser": [1], "expectPrefix": [True],
              "databaseName": [1]}.items() for v in vs}}
G["options of every command"] = {k: msg(v) for k, v in COMMON.items()}
G["first words"] = {f"hello with {k}: {str(v)[:60]}": msg({"hello": 1, k: v, "$db": "admin"}) for k, vs in {
    "client": [1, {}, {"driver": 1}, {"driver": {"name": "d", "version": "1"}, "os": {"type": "x"}}, {"driver": {"name": "d"}, "os": {"type": "x"}}, {"driver": {"name": "d", "version": "1"}, "os": {}}, {"application": {"name": "a" * 129}, "driver": {"name": "d", "version": "1"}, "os": {"type": "x"}}, {"application": 1, "driver": {"name": "d", "version": "1"}, "os": {"type": "x"}}, {"driver": {"name": "d" * 600, "version": "1"}, "os": {"type": "x"}}],
    "compression": [1, [], ["zlib"], ["nope"], [1], ["zlib"] * 1000, "zlib"], "saslSupportedMechs": [1, "x", "admin.x", ".", "admin.", ".x", "a" * 100_000], "speculativeAuthenticate": [1, {}, {"saslStart": 1}, {"saslStart": 1, "mechanism": "NOPE", "payload": b""}, {"saslStart": 1, "mechanism": "SCRAM-SHA-256", "payload": b"", "db": "admin"}, {"nope": 1}],
    "topologyVersion": [1, {}, {"processId": bson.ObjectId(bytes(12)), "counter": Int64(0)}], "maxAwaitTimeMS": [1, -1, "x"], "loadBalanced": [True, False, 1], "hostInfo": ["x"], "internalClient": [1, {"minWireVersion": 0, "maxWireVersion": 25}], "forShell": [1], "nope": [1]}.items() for v in vs}
SASL = lambda payload, **more: {"saslStart": 1, "mechanism": "SCRAM-SHA-256", "payload": payload, "$db": "admin", **more}
G["signing in"] = {k: [msg(m) for m in (v if isinstance(v, list) else [v])] for k, v in {
    "no payload": {"saslStart": 1, "mechanism": "SCRAM-SHA-256", "$db": "admin"}, "payload of 100 KB": SASL(b"n,,n=" + b"u" * 100_000 + b",r=abcdefghijkl"), "payload of 10 MB": SASL(b"n,,n=" + b"u" * 10_000_000 + b",r=abcdefghijkl"), "nonce of 1 MB": SASL(b"n,,n=u,r=" + b"r" * (1 << 20)),
    "payload is text": SASL("n,,n=u,r=abcdefghijkl"), "payload is text in base 64": SASL("biwsbj11LHI9YWJjZGVmZ2hpamts"), "payload of noise": SASL(b"\xff" * 100), "payload of commas": SASL(b"," * 1000), "payload with zeros": SASL(b"n,,n=u\0,r=abcdefghijkl"), "payload a number": SASL(1),
    "continue without a start": {"saslContinue": 1, "conversationId": 1, "payload": b"", "$db": "admin"}, "start twice": [SASL(b"n,,n=u,r=abcdefghijkl"), SASL(b"n,,n=u,r=abcdefghijkl")], "wrong conversation": [SASL(b"n,,n=u,r=abcdefghijkl"), {"saslContinue": 1, "conversationId": 9, "payload": b"c=biws,r=x,p=x", "$db": "admin"}],
    "noise as the second step": [SASL(b"n,,n=u,r=abcdefghijkl"), {"saslContinue": 1, "conversationId": 1, "payload": b"\xff" * 1000, "$db": "admin"}], "a command between the steps": [SASL(b"n,,n=u,r=abcdefghijkl"), {"ping": 1, "$db": "admin"}, {"saslContinue": 1, "conversationId": 1, "payload": b"c=biws,r=x,p=x", "$db": "admin"}],
    "15 starts": [SASL(b"n,,n=u,r=abcdefghijkl")] * 15, "logout without a sign-in": {"logout": 1, "$db": "admin"}, "a user name of dollars": SASL(b"n,,n={$ne:1},r=abcdefghijkl"), "a user name that is not UTF-8": SASL(b"n,,n=\xff\xfe,r=abcdefghijkl"),
}.items()}


def prefixes(m):
    """A message cut after every byte, with a length that fits."""
    return {f"the first {n} bytes": head(16 + n) + m[16:16 + n] for n in range(len(m) - 16)}


def swapped(m):
    """A message with every byte after the head replaced by others."""
    return {f"byte {i} as {v}": m[:i] + bytes([v]) + m[i + 1:] for i in range(16, len(m)) for v in sorted({0, 1, 0x7F, 0x80, 0xFF, m[i] ^ 1, m[i] ^ 2, m[i] + 1 & 255} - {m[i]})}


BASES = {"find": msg({"find": "c", "filter": {"a": {"$gt": 1}, "b": "x"}, "limit": 5, "$db": "t"}), "insert": msg({"insert": "junk", "ordered": True, "$db": "t"}, sequence("documents", {"a": [1, {"b": None}]}, {"n": 7, "t": "x"})),
         "aggregate": msg({"aggregate": "c", "pipeline": [{"$match": {"a": 1}}, {"$group": {"_id": "$a", "n": {"$sum": 1}}}], "cursor": {"batchSize": 2}, "$db": "t"}),
         "update": msg({"update": "junk", "$db": "t"}, sequence("updates", {"q": {"_id": 5}, "u": {"$set": {"a": 1}}, "upsert": True, "multi": False}))}
for title, m in BASES.items():
    G[f"{title} cut"] = prefixes(m)
    G[f"{title} changed"] = swapped(m)
LISTED = {"find cut", "find changed", "insert cut", "insert changed", "aggregate cut", "aggregate changed", "update cut", "update changed"}   # reported by kind of difference: there are thousands

# ---- how messages arrive, and what a stranger may use up: function of the server; the two answers must agree, or be as given

CHECKS = []


def check(name, want=None, auth=False):
    def keep(f):
        CHECKS.append((name, want, auth, f))
        return f
    return keep


@check("byte by byte")
def bytewise(s):
    return probe(s.port, [bytes([b]) for b in msg(FIND)])


@check("three messages in one packet")
def together(s):
    return probe(s.port, msg(FIND) + msg({"nope": 1, "$db": "t"}) + msg(P))


@check("a message, then the end of writing")
def ended(s):
    return probe(s.port, msg(FIND), end=True, then=b"")


@check("half a message, then the end of writing")
def half(s):
    return probe(s.port, msg(FIND)[:30], end=True, then=b"")


@check("5,000 commands before the first answer is read")
def ahead(s):
    k = Conn(s.port, 10)
    k.s.sendall(b"".join(msg(P, number=i) for i in range(1, 5001)))
    r = [k.one()[0] for _ in range(5000)]
    k.close()
    return r == list(range(1, 5001))


@check("a client that never reads doesn't hold up others", want=True)
def deaf(s):
    k = Conn(s.port, 10)
    k.ask("t", {"insert": "big", "documents": [{"_id": i, "b": bytes(1 << 20)} for i in range(8)]})
    held = []
    for _ in range(5):
        d = Conn(s.port, 1)
        try:
            for _ in range(40):
                d.s.sendall(msg({"find": "big", "$db": "t"}))
        except OSError:
            pass
        held.append(d)
    t = time.time()
    r = all(k.ask("admin", {"ping": 1})["ok"] == 1 for _ in range(50)) and time.time() - t < 3
    for d in held:
        d.close()
    k.close()
    return r


@check("answers that nobody reads take little memory", want=True)
def unread(s):
    k = Conn(s.port, 10)
    k.ask("t", {"insert": "big", "documents": [{"_id": i, "b": bytes(1 << 20)} for i in range(8)]})
    before = memory(s)
    d = Conn(s.port, .5)
    try:
        for _ in range(3000):
            d.s.sendall(msg({"find": "big", "batchSize": 8, "$db": "t"}))
    except OSError:
        pass
    grown = memory(s) - before
    d.close()
    return grown < 200 or f"{grown} MB"


@check("500 clients that end in the middle of a message")
def leave(s):
    for i in range(500):
        with socket.create_connection(("127.0.0.1", s.port), 10) as k:
            k.sendall(msg(FIND)[:i % 90])
            if i % 2:
                k.setsockopt(socket.SOL_SOCKET, socket.SO_LINGER, struct.pack("ii", 1, 0))
    return probe(s.port, GOOD)


@check("500 clients that send only the head of a message")
def heads(s):
    held = []
    for _ in range(500):
        k = socket.create_connection(("127.0.0.1", s.port), 10)
        k.sendall(head(1000) + b"\0")
        held.append(k)
    r = probe(s.port, GOOD)
    for k in held:
        k.close()
    return r, probe(s.port, GOOD)


@check("100 clients that announce 48 MB each and send little take little memory", want=True)
def announced(s):
    before, held = memory(s), []
    for _ in range(100):
        k = socket.create_connection(("127.0.0.1", s.port), 10)
        k.sendall(head(MAX) + bytes(1000))
        held.append(k)
    time.sleep(.5)
    grown = memory(s) - before
    for k in held:
        k.close()
    return grown < 100 or f"{grown} MB"


@check("the same before signing in", want=True, auth=True)
def announced_auth(s):
    return announced(s)


@check("30 strangers sending 40 MB each without an end take little memory", want=True, auth=True)
def poured(s):
    before, held = memory(s), []
    for _ in range(30):
        k = socket.create_connection(("127.0.0.1", s.port), 2)
        try:
            k.sendall(head(MAX) + bytes(40_000_000))
        except OSError:
            pass
        held.append(k)
    grown = memory(s) - before
    for k in held:
        k.close()
    return grown < 300 or f"{grown} MB"


@check("a compressed message of zeros takes little memory", want=True)
def bomb(s):
    before = memory(s)
    data = squeezed(b"", 2, size=1000, data=zlib.compress(bytes(1 << 28)))
    with concurrent.futures.ThreadPoolExecutor(8) as pool:
        list(pool.map(lambda _: probe(s.port, data), range(8)))
    return memory(s) - before < 200 or f"{memory(s) - before} MB"


@check("an error doesn't show what is in the server's memory", want=True)
def leak(s):
    """A compressed message that announces more than it holds: the rest must not be read, let alone sent back."""
    seen = set()
    for size in (100, 500, 1000, 4000, 8000):
        inner = b"\0\0\0\0\0" + struct.pack("<i", size - 5) + b"\x10a"
        k = Conn(s.port)
        try:
            k.s.sendall(squeezed(inner, 2, size=size))
            seen.add(len(k.one()[2]) < 400)
        except (OSError, ConnectionError):
            pass
        k.close()
    return seen <= {True}


@check("a cursor of another connection")
def cursor(s):
    a, b = Conn(s.port, 5), Conn(s.port, 5)
    a.ask("t", {"insert": "cur", "documents": [{} for _ in range(10)]})
    c = a.ask("t", {"find": "cur", "batchSize": 1})["cursor"]["id"]
    r = [b.ask("t", {"getMore": Int64(c + 1), "collection": "cur"}).get("code"), b.ask("t", {"getMore": Int64(c), "collection": "other"}).get("code"), b.ask("u", {"getMore": Int64(c), "collection": "cur"}).get("code"),
         len(b.ask("t", {"getMore": Int64(c), "collection": "cur"}).get("cursor", {}).get("nextBatch", []))]
    a.close()
    b.close()
    return r


@check("cursor numbers can't be guessed", want=True)
def guess(s):
    k = Conn(s.port, 5)
    k.ask("t", {"insert": "cur", "documents": [{} for _ in range(10)]})
    ids = [k.ask("t", {"find": "cur", "batchSize": 1})["cursor"]["id"] for _ in range(20)]
    k.close()
    steps = [abs(b - a) for a, b in zip(ids, ids[1:])]
    return len(set(ids)) == 20 and min(steps) > 1 << 32


@check("nonces of the server can't be guessed", want=True, auth=True)
def nonces(s):
    seen = []
    for _ in range(50):
        k = Conn(s.port, 5)
        r = k.ask("admin", {"saslStart": 1, "mechanism": "SCRAM-SHA-256", "payload": b"n,,n=boss,r=abcdefghijkl"})
        seen.append(re.search(rb"r=abcdefghijkl([^,]+)", r["payload"])[1])
        k.close()
    return len(set(seen)) == 50 and min(map(len, seen)) >= 20


@check("2,000 connections, one after the other")
def quick(s):
    for _ in range(2000):
        socket.create_connection(("127.0.0.1", s.port), 10).close()
    return probe(s.port, GOOD)


@check("a stranger can't sign others out or keep them out", want="ok", auth=True)
def wrong_passwords(s):
    for _ in range(30):
        k = Conn(s.port, 5)
        r = k.ask("admin", {"saslStart": 1, "mechanism": "SCRAM-SHA-256", "payload": b"n,,n=boss,r=abcdefghijkl"})
        # it lets those wait who send many wrong ones, so this doesn't
        k.s.sendall(msg({"saslContinue": 1, "conversationId": r["conversationId"], "payload": b"c=biws,r=" + re.search(rb"r=([^,]+)", r["payload"])[1] + b",p=" + b"A" * 43 + b"=", "$db": "admin"}))
        k.close()
    k = Conn(s.port, 5)
    boss(k)
    r = k.ask("admin", {"usersInfo": 1})
    k.close()
    return "ok" if r["ok"] == 1 else r


# ---- running

def memory(s):
    """MB of memory that the server uses."""
    with open(f"/proc/{s.proc.pid}/status") as f:
        return int(re.search(r"VmRSS:\s+(\d+)", f.read())[1]) // 1024


def boss(k):
    """Signs a connection in."""
    from common import wire
    wire.sign_in(lambda cmd: k.ask(cmd["$db"], {a: b for a, b in cmd.items() if a != "$db"}), *servers.ADMIN)


SIDES = ("ours", "real")


class Runner:
    def __init__(self, args):
        self.lab, self.args = servers.Lab(os.path.abspath(args.binary)), args
        self.pairs = {"": self.lab.pair("single"), ", not signed in": self.lab.pair("auth")}
        self.pool = {side: concurrent.futures.ThreadPoolExecutor(6) for side in SIDES}
        self.failed = self.count = 0
        self.gone = []   # how our server ended, each time a batch killed it
        for pair in self.pairs.values():
            for s in (pair.ours, pair.real):
                self.ready(s)

    def ready(self, s):
        k = Conn(s.port, 10)
        if s in (self.pairs[", not signed in"].ours, self.pairs[", not signed in"].real):
            boss(k)
        k.ask("t", {"insert": "c", "documents": [{"_id": i, "a": i} for i in range(10)]})
        k.close()

    def report(self, name, ok, detail=""):
        self.count, self.failed = self.count + 1, self.failed + (not ok)
        print(json.dumps({"id": f"hostile / {name}", "area": AREA, "feature": FEATURE, "status": "pass" if ok else "fail", "detail": "" if ok else detail}, ensure_ascii=False), flush=True)
        if not ok and self.args.show:
            print(f"{name}\n  {detail}", file=sys.stderr)

    def outcomes(self, side, s, data, end=False):
        """What a server does with each message. `end`: the client stops writing after it, so that no server waits for more. One that dies is started again, and the message that killed it is found."""
        start = time.time()
        run = lambda d: probe(s.port, d, end=end, wait=5 if end else WAIT)
        out = list(self.pool[side].map(run, data))
        if s.proc.poll() is None and probe(s.port, GOOD) == "ok, goes on":
            # silence may be mere slowness of a busy machine: once more, with time
            return [o if "silent" not in o or time.time() - start > 60 else probe(s.port, d, wait=1.5) for o, d in zip(out, data)] if sum("silent" in o for o in out) < 12 else out
        # the run one by one below replaces what was seen: a crash that needs company or earlier messages would leave no trace
        with contextlib.suppress(subprocess.TimeoutExpired): s.proc.wait(3)   # it may be about to end
        if side == "ours" and s.proc.poll() is not None:
            self.gone.append(f"exit code {s.proc.poll()} after a batch of {len(data)} messages: {s.log(3)[-300:]}")
        for i, d in enumerate(data):
            if s.proc.poll() is not None:
                s.start()
                self.ready(s)
            out[i] = run(d)
            if s.proc.poll() is not None or probe(s.port, GOOD, wait=3) != "ok, goes on":
                out[i] += f", AND THE SERVER IS GONE ({s.proc.poll()}): {s.log(3)[-200:]}"
                s.stop(signal.SIGKILL)
        if s.proc.poll() is not None:
            s.start()
            self.ready(s)
        return out

    def both(self, pair, data, end=False):
        with concurrent.futures.ThreadPoolExecutor(2) as two:
            out = list(two.map(lambda x: self.outcomes(x, getattr(pair, x), data, end), SIDES))
        for how in self.gone:   # here, not in the threads, which would mix their lines
            self.report("the server lives through a batch", False, how)
        self.gone = []
        return out

    def group(self, title, suffix, probes):
        names = [n for n in probes if self.args.only in f"{title}: {n}{suffix}"]
        if not names:
            return
        ours, real = self.both(self.pairs[suffix], [probes[n] for n in names])
        if title not in LISTED:
            for n, a, b in zip(names, ours, real):
                self.report(f"{title}: {n}{suffix}", a == b, f"ours: {a}; MongoDB: {b}")
            return
        kinds = collections.defaultdict(list)
        for n, a, b in zip(names, ours, real):
            if a != b:
                kinds[a, b].append(n)
        self.report(f"{title}{suffix}: {len(names)} messages", not kinds, f"{sum(map(len, kinds.values()))} differ. " + " | ".join(f"{len(v)} times, such as {v[0]}: ours: {a}; MongoDB: {b}" for (a, b), v in sorted(kinds.items(), key=lambda x: -len(x[1]))[:6]))

    def checks(self):
        for name, want, auth, f in CHECKS:
            if self.args.only not in name:
                continue
            pair, got = self.pairs[", not signed in" if auth else ""], []
            for side in SIDES if want is None else SIDES[:1]:
                s = getattr(pair, side)
                try:
                    r = f(s)
                except Exception as e:
                    r = f"{type(e).__name__}: {e}"
                if s.proc.poll() is not None:
                    r = f"{r}, and the server is gone: {s.log(3)}"
                    s.start()
                    self.ready(s)
                got.append(r)
            self.report(name, got[0] == (got[1] if want is None else want), f"ours: {got[0]}; " + (f"MongoDB: {got[1]}" if want is None else f"wanted: {want}"))

    def random(self):
        """Good messages with a few random changes, until the time is up."""
        r, end, kinds, n = random.Random(self.args.seed), time.time() + self.args.seconds, collections.OrderedDict(), 0
        pool = [*BASES.values(), msg(P), msg({"hello": 1, "$db": "admin"}), query("admin.$cmd", Q), summed(FIND), msg({"delete": "junk", "deletes": [{"q": {"a": {"$in": [1, "x", datetime.datetime(2020, 1, 1)]}}, "limit": 0}], "$db": "t"}),
                msg({"findAndModify": "junk", "query": {"_id": 9}, "update": {"$inc": {"a": 1}}, "upsert": True, "new": True, "$db": "t"}), msg({"count": "c", "query": {"a": {"$regex": "^x", "$options": "i"}}, "$db": "t"})]
        while time.time() < end:
            data = [change(r.choice(pool), r) for _ in range(600)]
            ours, real = self.both(self.pairs[""], data, end=True)
            n += len(data)
            for d, a, b in zip(data, ours, real):
                if a != b:
                    kinds.setdefault((a, b), []).append(d)
        self.report(f"random changes, seed {self.args.seed}", not kinds, f"{sum(map(len, kinds.values()))} of {n} differ. " + " | ".join(f"{len(v)} times: ours: {a}; MongoDB: {b}; {min(v, key=len).hex()}" for (a, b), v in sorted(kinds.items(), key=lambda x: -len(x[1]))[:10]))
        self.report(f"random changes, seed {self.args.seed}: the server lives", not any("GONE" in a for a, _ in kinds), " | ".join(f"{a}: {min(v, key=len).hex()}" for (a, _), v in kinds.items() if "GONE" in a)[:3000])


def change(m, r):
    """A message with one to three random changes, and most of the time a length that fits."""
    m = bytearray(m)
    for _ in range(r.randint(1, 3)):
        i, how = r.randrange(16, len(m)), r.random()
        if how < .4:
            m[i] = r.choice((0, 1, 2, 0x7F, 0x80, 0xFF, r.randrange(256)))
        elif how < .55:
            del m[i:i + r.randint(1, 8)]
        elif how < .7:
            m[i:i] = r.randbytes(r.randint(1, 8))
        elif how < .85 and i + 4 <= len(m):
            m[i:i + 4] = struct.pack("<i", r.choice((0, 1, -1, 4, 5, len(m), 2**31 - 1, -2**31, r.randrange(300))))
        else:
            j = r.randrange(16, len(m))
            m[i:i] = m[min(i, j):max(i, j)][:200]
        if len(m) < 18:
            break
    if r.random() < .95:
        m[:4] = struct.pack("<i", len(m))
    return bytes(m)


BEFORE_SIGN_IN = ("length", "operation", "flags", "sections", "documents", "depth", "size", "old messages", "compressed", "first words", "signing in", "databases")


def main():
    p = argparse.ArgumentParser()
    p.add_argument("--binary", default=os.path.join(HERE, "../../target/release/kalkidb"))
    p.add_argument("--only", default="", help="only checks whose name contains this text")
    p.add_argument("--show", action="store_true", help="also show the differences on stderr")
    p.add_argument("--seconds", type=float, default=15, help="how long to send randomly changed messages")
    p.add_argument("--seed", type=int, default=1)
    args = p.parse_args()
    run = Runner(args)
    try:
        for title, probes in G.items():
            run.group(title, "", probes)
            if title in BEFORE_SIGN_IN:
                run.group(title, ", not signed in", probes)
        run.checks()
        if args.seconds and args.only in "random changes":
            run.random()
    finally:
        run.lab.close()
    print(f"{run.count - run.failed} of {run.count} checks pass", file=sys.stderr)
    sys.exit(run.failed > 0)


if __name__ == "__main__":
    main()
