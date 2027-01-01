"""A write or a commit that is sent again after an unclean end is known, also if its record has left the change log meanwhile."""
from lab import *

s = Server("--replSet", "rs0", "--oplogSize", "8")
initiate([s])
c = s.c.t
c.c.insert_one({"_id": "n", "n": 0, "t": 0})
one = {"update": "c", "updates": [{"q": {"_id": "n"}, "u": {"$inc": {"n": 1}}}], "lsid": lsid(), "txnNumber": Int64(1)}
s.ok(one, "t")
ids = {"lsid": lsid(), "txnNumber": Int64(1), "autocommit": False}
s.ok({"update": "c", "updates": [{"q": {"_id": "n"}, "u": {"$inc": {"t": 1}}}], **ids, "startTransaction": True}, "t")
s.ok({"commitTransaction": 1, **ids})
start = c.client.local["oplog.rs"].find_one()["ts"]
for i in range(1500):
    c.fill.replace_one({"_id": i % 5}, {"b": os.urandom(40000)}, upsert=True)
if not until(lambda: c.client.local["oplog.rs"].find_one()["ts"] > start, 40):
    setup("the log does not get shorter")
time.sleep(3)
s.kill()
s.start()
until(lambda: primary(s), 30)
again, commit = s.run(one, "t"), s.run({"commitTransaction": 1, **ids})
now = s.c.t.c.find_one({"_id": "n"})
print(again.get("ok"), again.get("codeName"), "| commit", commit.get("ok"), commit.get("codeName"), "|", now)
verdict(now != {"_id": "n", "n": 1, "t": 1} or commit.get("ok") != 1, f"{now}, the commit: {commit.get('codeName', 'ok')}")
