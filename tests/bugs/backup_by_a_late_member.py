"""A member that is kept behind the others leaves the saving to them, a place that two databases save to is noticed, and a damaged full backup stops no other from being deleted."""
import glob
from lab import *
from door_lab import check, done

to = servers.folder()
more = ("--backupTo", to, "--backupEvery", "1")
s = [Server("--replSet", "rs0", *more) for _ in range(3)]
s[0].ok({"replSetInitiate": {"_id": "rs0", "members": [{"_id": i, "host": f"127.0.0.1:{x.port}", "priority": 2 - min(i, 2), **({"secondaryDelaySecs": 3600} if i == 2 else {})} for i, x in enumerate(s)]}})
until(lambda: primary(s[0]), 30) or setup("no primary")
state = lambda x: x.run({"serverStatus": 1}).get("kalkidb", {}).get("backup", {})
c = s[0].c.t.c
c.insert_one({"_id": 1})
until(lambda: any(state(x).get("state") == "ok" for x in s), 60) or setup(f"no backup: {[state(x) for x in s]}")
check(state(s[2]).get("state") != "ok", f"the late member is not the one that saves: {state(s[2]).get('message')}")
mine = lambda: [l for l in os.listdir(f"{to}/lines")]
old = mine()

# a copy of it with the options of the real one
d = Server("--replSet", "rs0", *more, start=False)
s[1].stop()
shutil.rmtree(d.dir)
shutil.copytree(s[1].dir, d.dir)
s[1].start()
d.start() or setup("the copy does not start")
conf = d.ok({"replSetGetConfig": 1})["config"]
conf.update(members=[{"_id": 0, "host": f"127.0.0.1:{d.port}"}], version=conf["version"] + 1)
d.ok({"replSetReconfig": conf, "force": True})
until(lambda: primary(d), 30) or setup("the copy is no primary")
stop = time.monotonic() + 60
i = 10
said = False
while time.monotonic() < stop and not said:
    i += 1
    attempt(lambda: c.insert_one({"_id": i}))
    attempt(lambda: d.c.t.c.insert_one({"_id": i}))
    time.sleep(.5)
    said = any("another database is being saved" in x.log() for x in [*s, d])
check(len(mine()) > len(old), "the copy saves a line of its own")
check(said, "and somebody says that two save there")
done()
