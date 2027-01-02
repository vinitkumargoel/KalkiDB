"""A server that starts itself again, as after its first copy, keeps to it until the end that a connection which is closed doesn't end it: others may still write to one at that moment."""
from lab import *
from common.shims import shim
from door_lab import check, done

if not sys.platform.startswith("linux"):
    skip("it puts a library between the server and the system, which works on Linux alone")
told = f"{servers.folder()}/told"
s = replset(1)[0]
s.c.t.c.insert_many([{"_id": i} for i in range(100)])
os.environ.update(LD_PRELOAD=shim("pipes"), PIPES=told)
new = Server("--replSet", "rs0")
c = s.c.admin.command("replSetGetConfig")["config"]
c["version"] += 1
c["members"].append({"_id": 1, "host": f"127.0.0.1:{new.port}"})
s.ok({"replSetReconfig": c})
check(until(lambda: attempt(new.run, {"hello": 1}).get("secondary"), 60), "the new member has its copy")
check("starting over" in new.log(), "it has started itself again for that")
check(not os.path.exists(told), "closed connections never end it meanwhile")
check(new.c.get_database("t", read_preference=pymongo.ReadPreference.SECONDARY_PREFERRED).c.count_documents({}) == 100, "it has all documents")
done()
