"""Code with a scope that is no document is refused in a bucket's column, as it is anywhere else. Stored, it makes every reply with it unreadable."""
from bucket_lab import *

s = Server()
w = Wire(s.port)
w.ok({"create": "s", "timeseries": {"timeField": "t"}}, "db")
code, scope = b"\x02\0\0\0x\0", struct.pack("<I", 12) + b"\x7fzz\0\xff\xff\xff\0"
r = insert(w, bucket(0, {"v": column(15, struct.pack("<I", 4 + len(code) + len(scope)) + code + scope)}))
print("insert:", str(r)[:200])
bad = False
try:
    print(w.run({"find": "s"}, "db"))
except bson.errors.InvalidBSON as e:
    bad = True
    print("the reply is not BSON:", e)
verdict(bad or r["ok"] == 1 and not r.get("writeErrors"), "a broken value was stored, and no client can read the collection")
