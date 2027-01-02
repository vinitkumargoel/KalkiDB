"""Counts that are too large for a number end in an answer, and a command that fails is answered once, also when the client is ready for more answers."""
from lab import *
from door_lab import check, done

c = Server("--replSet", "cfg", "--configsvr")
initiate([c], "cfg", configsvr=True)
part = lambda n: Binary(bytes([16, 0]) + struct.pack("<qQddd", 5, n, 0., 0., 0.) + struct.pack("<I", 0), 0)
pipe = [{"$documents": [{"a": part(2**64 - 1)}, {"a": part(5)}]}, {"$group": {"_id": None, "x": {"$_sumOf": "$a"}, "c": {"$_avgOf": "$a"}}}]
r = c.run({"aggregate": 1, "pipeline": pipe, "cursor": {}})
print(str(r)[:200])
check("ok" in r and c.run({"ping": 1}).get("ok") == 1, "the sum is answered, and the server goes on")

s = Server("--replSet", "rs0")   # (not begun, so that it takes no writes)
for cmd in ({"applyOps": [{"op": "n", "ns": "", "o": {}}], "maxAwaitTimeMS": 1000, "$db": "t"}, {"insert": "c", "documents": [{}], "$db": "t"}, {"nothing": 1, "$db": "t"}):
    k = socket.create_connection(("127.0.0.1", s.port), 5)
    body = struct.pack("<IB", 1 << 16, 0) + bson.encode(cmd)
    k.sendall(struct.pack("<iiii", 16 + len(body), 1, 0, 2013) + body)
    k.settimeout(1.5)
    n = got = 0
    try:
        while got < 1 << 16:
            b = k.recv(1 << 16)
            if not b:
                break
            got += len(b)
            n += 1
    except OSError:
        pass
    k.close()
    check(0 < got < 1000, f"{next(iter(cmd))}: one answer of {got} bytes")
done()
