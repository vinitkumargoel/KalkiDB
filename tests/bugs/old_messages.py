"""OP_QUERY and OP_GET_MORE are gone from the protocol but for a client's first commands: each is answered with MongoDB's error in its own form, and the connection goes on."""
from lab import *

s = Server()
s.ok({"insert": "c", "documents": [{"_id": 1}]}, "d")


def old(w, op, body):
    w.s.sendall(struct.pack("<iiii", 16 + len(body), 1, 0, op) + body)
    n = struct.unpack("<i", w._get(4))[0]
    d = w._get(n - 4)
    op, flags = struct.unpack("<i", d[8:12])[0], struct.unpack("<i", d[12:16])[0]
    return op, flags, bson.decode(d[32:])


def asked(w, ns, q):
    return old(w, 2004, struct.pack("<i", 0) + ns.encode() + b"\0" + struct.pack("<ii", 0, -1) + bson.encode(q))


w, bad = Wire(s.port), []
for what, f, right in (("hello", lambda: asked(w, "admin.$cmd", {"hello": 1}), lambda op, fl, d: d["ok"] == 1), ("isMaster", lambda: asked(w, "admin.$cmd", {"isMaster": 1}), lambda op, fl, d: d["ok"] == 1),
                       ("a command", lambda: asked(w, "d.$cmd", {"drop": "c"}), lambda op, fl, d: d["ok"] == 0 and d["code"] == 352), ("a find", lambda: asked(w, "d.c", {}), lambda op, fl, d: fl & 2 and d["code"] == 5739101),
                       ("a getMore", lambda: old(w, 2005, struct.pack("<i", 0) + b"d.c\0" + struct.pack("<iq", 0, 77)), lambda op, fl, d: fl & 2 and d["code"] == 5739101)):
    try:
        op, flags, d = f()
    except Lost:
        bad.append(f"{what}: the connection was closed")
        w = Wire(s.port)
        continue
    print(what, op, flags, d if not d.get("ok") else "ok")
    if op != 1 or not right(op, flags, d):
        bad.append(what)
if w.run({"count": "c"}, "d").get("n") != 1:
    bad.append("the connection afterwards, or the collection is gone")
verdict(bool(bad), f"old messages answered wrongly: {bad}")
