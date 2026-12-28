"""A config server must refuse a replSetReconfig without configsvr:true, and start again afterwards."""
from lab import *
a = Server("--configsvr", "--replSet", "cfg"); initiate([a], "cfg", configsvr=True)
c = a.ok({"replSetGetConfig": 1})["config"]; c.pop("configsvr"); c["version"] += 1
r = a.run({"replSetReconfig": c}); print("replSetReconfig:", r.get("ok"), r.get("code"), r.get("errmsg"))
a.stop(); up = a.start(); print("starts again:", up, a.log().strip().splitlines()[-1])
verdict(not up, "restart after such a reconfig")
