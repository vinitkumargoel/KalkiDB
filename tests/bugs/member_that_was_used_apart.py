"""A server with a copy of a member's data that was made usable by itself isn't taken into the set again before it is emptied, and the set goes on as it is."""
from lab import *
from door_lab import check, done

m = replset(3)
c = m[0].c.get_database("t", write_concern=pymongo.WriteConcern("majority", wtimeout=10000)).c
c.insert_many([{"_id": i} for i in range(200)])
conf = lambda s: s.ok({"replSetGetConfig": 1})["config"]
m[2].stop()
x = Server("--replSet", "rs0", start=False)
shutil.rmtree(x.dir)
shutil.copytree(m[2].dir, x.dir)
m[2].start()
x.start() or setup("the copy does not start")
mine = conf(x)
mine.update(members=[{"_id": 0, "host": f"127.0.0.1:{x.port}"}], version=mine["version"] + 1)
x.ok({"replSetReconfig": mine, "force": True})
until(lambda: primary(x), 30) or setup("the copy is no primary by itself")
x.c.t.c.insert_one({"_id": "apart"})
c.insert_many([{"_id": i} for i in range(200, 1000)])


def add():
    n = conf(m[0])
    n["version"] += 1
    n["members"].append({"_id": 7, "host": f"127.0.0.1:{x.port}"})
    return m[0].run({"replSetReconfig": n})


r = add()
print(str(r)[:300])
check(r.get("ok") != 1, "it is refused")
time.sleep(5)
check(primary(m[0]) and len(conf(m[0])["members"]) == 3, "the set has the same members and its primary")
check(attempt(lambda: c.insert_one({"_id": "after"}).acknowledged) is True and c.count_documents({}) == 1001, "and all that was confirmed")
x.stop()
shutil.rmtree(x.dir)
os.mkdir(x.dir, 0o700)
x.start() or setup("no start of the empty one")
r = None
check(until(lambda: add().get("ok") == 1, 20), "once it is empty it is taken")
check(until(lambda: x.run({"hello": 1}).get("secondary") and x.c.get_database("t", read_preference=pymongo.ReadPreference.SECONDARY).c.count_documents({}) == 1001, 40), "and gets the data")
done()
