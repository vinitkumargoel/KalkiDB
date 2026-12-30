"""What the servers of a cluster tell each other in a command is refused from a user, at a shard as at any other server."""
from guarded import *

with Guarded(1) as k:
    k.r.app.c.insert_one({"_id": 0})
    k.shard().admin.command("createUser", "low", pwd="pw", roles=[{"role": "readWrite", "db": "app"}])
    w, bad = wire(k.servers["s0"], "low"), []
    changes = k.r.app.c.watch(max_await_time_ms=200)
    w.run({"insert": "c", "documents": [{"_id": "hidden"}], "_quiet": True}, "app")
    k.r.app.c.insert_one({"_id": "last"})
    seen = []
    until(lambda: (e := changes.try_next()) and seen.append(e["documentKey"]["_id"]) or "last" in seen, 10)
    if "hidden" not in seen and k.r.app.c.find_one({"_id": "hidden"}):
        bad.append("a write that change streams never show")
    for name, value in (("_quiet", True), ("_uuid", Binary(uuid.uuid4().bytes, 4)), ("_range", {}), ("_there", True), ("_moved", {}), ("_asks", 1), ("_began", bson.Timestamp(1, 1)), ("_open", True)):
        if w.run({"find": "c", name: value}, "app")["ok"] == 1:
            bad.append(name)
    verdict(bool(bad), f"taken from a user: {bad}")
