"""A heartbeat from a replica set of another name is refused with InconsistentReplicaSetNames (108), as MongoDB does, not with FailPointEnabled."""
from lab import *
a = Server("--replSet", "one"); initiate([a], "one")
r = a.run({"replSetHeartbeat": "two", "configVersion": 1, "from": "", "term": 1}); print(r.get("ok"), r.get("code"), r.get("codeName"), r.get("errmsg"))
verdict(r.get("ok") == 0 and r.get("code") != 108, "a heartbeat from another replica set")
