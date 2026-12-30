"""$currentOp with idleConnections:true leaks every tenant's connection metadata. A plain user (no inprog right) running the
stage with allUsers:false still receives, for the idle connections of OTHER users, the client IP and port, appName, driver,
OS, platform and the env/agent field. The op/idleSession branches are filtered by the requesting user, but the
idle-connection branch of running() is not."""
from lab import *

s = Server("--auth")
s.c.admin.command("createUser", "boss", pwd="pw", roles=["root"])
boss = pymongo.MongoClient("127.0.0.1", s.port, username="boss", password="pw", directConnection=True)
for t in "ab":
    boss.admin.command("createUser", "u" + t, pwd="pw", roles=[{"role": "readWrite", "db": "t" + t}])

# tenant A connects with a private appName and leaves the connection idle
a = pymongo.MongoClient("127.0.0.1", s.port, username="ua", password="pw", authSource="admin",
                        directConnection=True, appname="TENANT_A_PRIVATE_APP")
a.ta.c.insert_one({"_id": 1})
a.admin.command("ping")

# tenant B has rights on tb only and asks for its own ops
b = pymongo.MongoClient("127.0.0.1", s.port, username="ub", password="pw", authSource="admin", directConnection=True)
rows = list(b.admin.aggregate([{"$currentOp": {"allUsers": False, "idleConnections": True}}]))
leaked = [x for x in rows if x.get("appName") == "TENANT_A_PRIVATE_APP"]
verdict(bool(leaked),
        f"tenant B saw {len(leaked)} of tenant A's connections, e.g. client {leaked[0].get('client')} "
        f"metadata {leaked[0].get('clientMetadata')}" if leaked else "B saw only its own connections")
