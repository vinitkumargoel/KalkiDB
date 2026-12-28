"""lab.py must start a server, a set of two and a cluster with two shards, and each of them must answer."""
from lab import *

s = Server()
w = Wire(s.port)
w.s.sendall(msg(1, "admin", {"ping": 1}) + msg(2, "admin", {"ping": 1}))
two = [w.recv().get("ok"), w.recv().get("ok")]
w.close()
s.c.t.c.insert_one({"_id": 1})
s.stop()
if not s.start():
    setup("no restart")
kept = s.c.t.c.count_documents({})

a, b = replset(2)
a.ok({"insert": "c", "documents": [{"_id": 1}], "writeConcern": {"w": 2}}, "t")

with Cluster(shards=2) as c:
    c.r.t.c.insert_one({"_id": 1})
    shards = len(c.r.admin.command("listShards")["shards"])
    found = c.r.t.c.count_documents({})

verdict(two != [1, 1] or kept != 1 or not primary(a) or primary(b) or shards != 2 or found != 1, f"pipelined {two}, kept {kept}, shards {shards}, found {found}")
