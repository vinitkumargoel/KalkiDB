"""Members can't be taken out of a set one after the other until those that are left would not have what was confirmed with w: "majority"."""
from lab import *

s = replset(5)
a = s[0]
t = a.c.t.get_collection("c", write_concern=pymongo.WriteConcern("majority", wtimeout=5000))
t.insert_one({"_id": 0})
until(lambda: all(x.c.t.c.with_options(read_preference=pymongo.ReadPreference.SECONDARY_PREFERRED).count_documents({}) == 1 for x in s), 20)
for x in s[3:]:
    x.c.admin.command("fsync", lock=True)
t.insert_many([{"_id": i} for i in range(1, 200)])


def without(x):
    c = a.c.admin.command("replSetGetConfig")["config"]
    c["members"] = [m for m in c["members"] if m["host"] != f"127.0.0.1:{x.port}"]
    c["version"] += 1
    return attempt(a.c.admin.command, "replSetReconfig", c)


r = [without(s[1]), without(s[2])]
print(r)
took = "rror" not in str(r[1])
for x in s[3:]:
    x.c.admin.command("fsyncUnlock")
if not took and not until(lambda: "rror" not in str(without(s[2])), 20):
    verdict(True, "it is refused although they have caught up")
if "rror" in str(r[0]):
    verdict(True, "the first one is refused, which does no harm")
verdict(took, "two of five could go although the others had not got 199 confirmed writes" if took else "the second one has to wait for the others")
