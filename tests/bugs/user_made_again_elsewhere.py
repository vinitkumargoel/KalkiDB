"""A user who is dropped and made again is another one: through another router, where the old connection is still open, and for cursors on a secondary."""
from guarded import *

bad = []
with Guarded(shards=1, routers=2) as c:
    c.r.app.c.insert_many([{"_id": i} for i in range(10)])
    for n, wait in enumerate((0, .5, 2)):
        name = f"z{n}"
        c.r.admin.command("createUser", name, pwd="pw", roles=[{"role": "read", "db": "app"}])
        old = sign(c.servers["router1"], name)
        until(lambda: old.app.c.find_one(), 10)
        c.r.admin.command("dropUser", name)
        c.r.admin.command("createUser", name, pwd="other", roles=["root"])
        time.sleep(wait)
        said = attempt(old.app.c.insert_one, {"by": name})
        print("through a router:", wait, said if isinstance(said, str) else "written")
        if not isinstance(said, str):
            bad.append("an old connection has the rights of the new user")

s = guarded_set(2)
root = sign(s[0])
root.app.get_collection("c", write_concern=pymongo.WriteConcern(2)).insert_many([{"_id": i} for i in range(10)])


def make(pwd):
    root.admin.command("createUser", "bob", pwd=pwd, roles=[{"role": "read", "db": "app"}], writeConcern={"w": 2})
    until(lambda: sign(s[1], "bob", pwd).admin.command("ping"), 10)
    return sign(s[1], "bob", pwd, readPreference="secondaryPreferred")


near = pymongo.ReadPreference.SECONDARY_PREFERRED
old = make("pw")
cursor = old.app.command({"find": "c", "batchSize": 1}, read_preference=near)["cursor"]["id"]
root.admin.command("dropUser", "bob", writeConcern={"w": 2})
new = make("pw2")
r = attempt(new.app.command, {"killCursors": "c", "cursors": [Int64(cursor)]}, read_preference=near)
print("on a secondary:", r)
if isinstance(r, dict) and r.get("cursorsKilled"):
    bad.append("the new user ends a cursor of the old one")
verdict(bool(bad), "; ".join(bad) if bad else "nothing of the old user is the new one's")
