"""A member of a set that gets another address, another role or the lead counts only once it can: no change leaves two majorities, no primary at all, or a server that does not start again. A change that was undone is not confirmed."""
from lab import *
from door_lab import check, done

at = lambda s: f"127.0.0.1:{s.port}"
new = lambda: Server("--replSet", "rs0")
conf = lambda s: s.ok({"replSetGetConfig": 1})["config"]
leads = lambda s: s.run({"hello": 1}).get("isWritablePrimary")


def ask(s, change, **more):
    c = conf(s)
    c["version"] += 1
    change(c)
    try:
        return s.run({"replSetReconfig": c, **more}, timeout=40)
    except OSError as e:
        return {"ok": 0, "errmsg": str(e)}


def end(*all):
    [s.kill() for s in all]


# one member alone, which hands over in one step
a, b = new(), new()
initiate([a])
def hand(c):
    c["members"][0]["priority"] = 0
    c["members"].append({"_id": 1, "host": at(b)})
r = ask(a, hand)
check(r["ok"] != 1 and leads(a), f"the lead can't go to a member that has nothing yet: {r.get('errmsg', r)[:120]}")
a.stop()
check(a.start() and until(lambda: leads(a), 20), "and the server starts again")
r = ask(a, lambda c: c["members"].append({"_id": 1, "host": f"localhost:{a.port}"}))
check(r["ok"] != 1, f"one server can't be in the set twice: {r.get('errmsg', r)[:120]}")

# an arbiter, and what a write waits for
ok = ask(a, lambda c: c["members"].append({"_id": 1, "host": at(b), "priority": 1}))
until(lambda: b.run({"hello": 1}).get("secondary") and not any(m.get("newlyAdded") for m in conf(a)["members"]), 30) or setup(f"no second member: {ok}")
c = new()
r = ask(a, lambda x: x["members"].append({"_id": 2, "host": at(c), "arbiterOnly": True}))
check(r["ok"] != 1 and "setDefaultRWConcern" in str(r), f"an arbiter doesn't lower the default write concern by the way: {r.get('errmsg', r)[:140]}")
a.ok({"setDefaultRWConcern": 1, "defaultWriteConcern": {"w": "majority"}})
r = ask(a, lambda x: x["members"].append({"_id": 2, "host": at(c), "arbiterOnly": True}))
check(r["ok"] == 1 and until(lambda: c.run({"hello": 1}).get("arbiterOnly"), 20), f"with a default that somebody chose it comes: {r.get('errmsg', 'ok')[:100]}")

# it becomes a member with data while it is away
c.stop()
until(lambda: any(m["health"] == 0 for m in a.ok({"replSetGetStatus": 1})["members"]), 30)
ask(a, lambda x: x["members"].pop(2))
a.c.t.c.insert_one({"_id": 1})
r = ask(a, lambda x: x["members"].append({"_id": 2, "host": at(c)}))
c.start()
got = lambda: attempt(lambda: c.c.get_database("t", read_preference=pymongo.ReadPreference.SECONDARY_PREFERRED).c.count_documents({})) == 1
check(r["ok"] == 1 and until(got, 40), "an arbiter that becomes a member with data while it was away has the data")

# only one that is down could lead
c.stop()
until(lambda: any(m["health"] == 0 for m in a.ok({"replSetGetStatus": 1})["members"]), 30)
def down(x):
    for m in x["members"][:2]:
        m["priority"] = 0
r = ask(a, down)
check(r["ok"] != 1 and leads(a), f"no change leaves only a member that is down able to lead: {r.get('errmsg', r)[:120]}")
end(a, b, c)

# a member's place is given to another server: that one has no vote until it has the data
a, b, c = s = replset(3)
d = new()
for m in (b, c):
    m.p.send_signal(signal.SIGSTOP)
time.sleep(.5)
def move(x):
    x["members"][1]["host"] = at(d)
t = []
w = threading.Thread(target=lambda: t.append(ask(a, move)))
w.start()
w.join(15)
said = attempt(a.c.get_database("t", write_concern=pymongo.WriteConcern(w="majority", wtimeout=4000)).c.insert_one, {"_id": "one side"})
check(isinstance(said, str), f"an empty server in the place of a member doesn't make a majority: {str(said)[:100]}")
for m in (b, c):
    m.p.send_signal(signal.SIGCONT)
w.join()
until(lambda: sum(bool(attempt(leads, m) is True) for m in (a, b, c)) == 1, 40)
n = [m for m in (a, b, c) if attempt(leads, m) is True]
check(len(n) == 1, f"there is one primary: {len(n)}")
end(a, b, c, d)

# forced, with what is left
a, b, c = replset(3)
a.c.get_database("t", write_concern=pymongo.WriteConcern(w=3)).c.insert_one({"_id": 1})
d = new()
for m in (b, c):
    m.p.send_signal(signal.SIGSTOP)
t = []
w = threading.Thread(target=lambda: t.append(ask(a, lambda x: x["members"].append({"_id": 3, "host": at(d)}))))
w.start()
until(lambda: d.run({"hello": 1}).get("secondary") and attempt(lambda: d.c.get_database("t", read_preference=pymongo.ReadPreference.SECONDARY_PREFERRED).c.count_documents({})) == 1, 40)
end(a, b, c)
w.join()
r = ask(d, lambda x: x.update(members=[m for m in x["members"] if m["host"] == at(d)]), force=True) if attempt(conf, d) else {"ok": 0}
check(r["ok"] == 1 and until(lambda: leads(d), 20), f"the one that is left can be made primary: {r.get('errmsg', 'ok')[:120]}")
done()
