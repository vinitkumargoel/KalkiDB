"""With an arbiter, a member that is dead can be taken out of the vote, also once the primary has been started again."""
from lab import *

s = [Server("--replSet", "rs0") for _ in range(3)]
hosts = [f"127.0.0.1:{m.port}" for m in s]
s[0].ok({"replSetInitiate": {"_id": "rs0", "members": [{"_id": i, "host": h, **({"arbiterOnly": True} if i == 2 else {"priority": 2 - i})} for i, h in enumerate(hosts)]}})
if not until(lambda: primary(s[0]) and s[1].run({"hello": 1}).get("secondary") and s[2].run({"hello": 1}).get("arbiterOnly"), 40):
    setup("no set")
s[0].c.t.get_collection("c", write_concern=pymongo.WriteConcern("majority")).insert_one({})
s[1].kill()
s[0].c.t.get_collection("c", write_concern=pymongo.WriteConcern(1)).insert_one({})
time.sleep(1)
s[0].kill()
s[0].start()
if not until(lambda: primary(s[0]), 40):
    setup("no primary again")
time.sleep(2)
now = s[0].run({"replSetGetConfig": 1})["config"]
now["version"] += 1
now["members"][1].update(votes=0, priority=0)
r = s[0].run({"replSetReconfig": now, "maxTimeMS": 10000}, timeout=30)
print(r.get("ok"), r.get("errmsg"))
verdict(r.get("ok") != 1, str(r.get("errmsg") or "it is taken out"))
