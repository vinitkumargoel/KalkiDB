"""replSetReconfig on a config server takes a configuration without configsvr:true, and then the server cannot start again."""
import sys
from _c6 import *
a = Server(sys.argv[1], "--configsvr", "--replSet", "cfg"); initiate([a], "cfg", configsvr=True)
c = a.ok({"replSetGetConfig": 1})["config"]; c.pop("configsvr"); c["version"] += 1
r = a.run({"replSetReconfig": c}); print("replSetReconfig:", r.get("ok"), r.get("code"), r.get("errmsg"))
a.stop(); up = a.start(); print("starts again:", up, a.log().strip().splitlines()[-1])
verdict(not up, "restart after such a reconfig")
