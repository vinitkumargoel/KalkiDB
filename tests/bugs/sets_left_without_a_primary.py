"""No change of a set's configuration leaves it without a primary for good: numbers that are none, versions that leave no next one, majorities that are not there. A write that waits for a named concern is not confirmed when its name goes."""
from lab import *

bad = []
s = replset(3)
nan = float("nan")
conf = lambda: s[0].ok({"replSetGetConfig": 1})["config"]


def ask(change, **more):
    c = conf()
    c["version"] += 1
    change(c)
    return s[0].run({"replSetReconfig": c, **more}, timeout=40)


def refused(what, change, **more):
    r = ask(change, **more)
    if r["ok"] == 1:
        bad.append(f"{what} is taken")


lone = Server("--replSet", "rs1")
if lone.run({"replSetInitiate": {"_id": "rs1", "members": [{"_id": 0, "host": f"127.0.0.1:{lone.port}", "priority": nan}]}})["ok"] == 1:
    bad.append("a set begins with a priority that is no number")
for force in ({}, {"force": True}):
    refused(f"a priority that is no number {force}", lambda c: c["members"][1].update(priority=nan), **force)
    refused(f"a time limit that is no number {force}", lambda c: c["settings"].update(heartbeatTimeoutSecs=nan), **force)
    refused(f"the last version {force}", lambda c: c.update(version=2147483647), **force)

# a named concern that goes while somebody waits for it
r = ask(lambda c: (c["members"][0].update(tags={"dc": "a"}), c["members"][1].update(tags={"dc": "b"}), c["members"][2].update(tags={"dc": "c"}), c["settings"].update(getLastErrorModes={"all": {"dc": 3}})))
if r["ok"] != 1:
    setup(f"no named concern: {r}")
s[2].p.send_signal(signal.SIGSTOP)
said = []
t = threading.Thread(target=lambda: said.append(s[0].run({"insert": "c", "documents": [{"_id": 1}], "writeConcern": {"w": "all", "wtimeout": 15000}}, "t", timeout=30)))
t.start()
time.sleep(1)
r = ask(lambda c: c["settings"].update(getLastErrorModes={}))
t.join()
s[2].p.send_signal(signal.SIGCONT)
if r["ok"] != 1 or not said:
    setup(f"the name did not go: {r} {said}")
if not said[0].get("writeConcernError"):
    bad.append(f"a write is confirmed for a concern that was not met: {said[0]}")

# a majority that is not there
until(lambda: s[2].run({"hello": 1}).get("secondary"), 20)
s[2].kill()
until(lambda: any(m["health"] == 0 for m in s[0].ok({"replSetGetStatus": 1})["members"]), 30)
refused("a configuration of which most members are down", lambda c: c["members"].pop(1))
if not primary(s[0]):
    bad.append("the primary is gone")
if ask(lambda c: c["members"].pop(2))["ok"] != 1:
    bad.append("the member that is down can't be taken out")
s[1].kill()
s[1].start()
if not until(lambda: s[1].run({"hello": 1}).get("secondary"), 30):
    bad.append("a member does not come back")
verdict(bool(bad), "; ".join(bad) or "all refused, and the set goes on")
