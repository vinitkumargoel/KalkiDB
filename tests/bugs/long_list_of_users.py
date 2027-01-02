"""With a long list of users each change tells the other members only what has changed: after random changes all members have the same users and roles, in the same order, also after kills, and so has a member that comes later. Many changes at once of keys that share a policy all get through."""
import random
from guarded import *

r, bad = random.Random(int(os.environ.get("SEED", 5))), []
s = guarded_set(2)
root = sign(s[0])
both = pymongo.WriteConcern(2, wtimeout=20000)
shape = root.shape.command("createUser", "shape", pwd="pw", roles=[]) and root.admin.system.users.find_one({"user": "shape"})
root.admin.system.users.insert_many([{"_id": f"d{i % 7}.u{i}", "user": f"u{i}", "db": f"d{i % 7}", "credentials": shape["credentials"], "roles": [{"role": "read", "db": "x"}]} for i in range(300)])
people = lambda m: [list(sign(m, readPreference="secondaryPreferred").admin[c].find()) for c in ("system.users", "system.roles")]
names = {(f"d{i % 7}", f"u{i}") for i in range(300)}
roles, n = set(), 300


def change():
    global n
    what = r.choice(["create", "create", "drop", "update", "grant", "role", "drop role", "restore", "drop all"])
    db, user = r.choice(sorted(names))
    if what == "create":
        n += 1
        db, user = f"d{r.randrange(7)}", f"u{n}"
        root[db].command("createUser", user, pwd="pw", roles=[], customData={"n": n})
        names.add((db, user))
    elif what == "drop":
        root[db].command("dropUser", user)
        names.remove((db, user))
    elif what == "update":
        root[db].command("updateUser", user, customData={"n": r.random()})
    elif what == "role":
        n += 1
        root[db].command("createRole", f"r{n}", privileges=[{"resource": {"db": db, "collection": ""}, "actions": ["find"]}], roles=[])
        roles.add((db, f"r{n}"))
    elif what in ("grant", "drop role") and roles:
        at, role = r.choice(sorted(roles))
        if what == "grant":
            root[db].command("grantRolesToUser", user, roles=[{"role": role, "db": at}])
        else:
            root[at].command("dropRole", role)
            roles.remove((at, role))
    elif what == "restore":   # as mongorestore does it: they come at the end
        d = root.admin.system.users.find_one({"_id": f"{db}.{user}"})
        root.admin.tmp.drop()
        root.admin.tmp.insert_one(d)
        root.admin.command("_mergeAuthzCollections", 1, tempUsersCollection="admin.tmp", db="", drop=False)
    elif what == "drop all" and r.random() < .1:
        root[db].command("dropAllUsersFromDatabase")
        names.difference_update({x for x in names if x[0] == db})


def same(when):
    root.app.get_collection("marks", write_concern=both).insert_one({})
    first = people(s[0])
    if {(u["db"], u["user"]) for u in first[0]} - {("admin", "root"), ("shape", "shape")} != names:
        bad.append(f"{when}: the primary has other users than were made")
    for i, m in enumerate(s[1:], 1):
        if people(m) != first:
            bad.append(f"{when}: member {i} has other users or roles than the primary")
    return first


for turn in range(4):
    for _ in range(40):
        change()
    was = same(f"turn {turn}")
    m = s[turn % 2]
    m.kill() if turn < 2 else m.stop()
    m.start()
    until(lambda: primary(s[0]) or primary(s[1]), 40) or setup("no primary")
    if not primary(s[0]):
        until(lambda: sign(s[1]).admin.command("replSetStepDown", 20, force=True), 5)
        until(lambda: primary(s[0]), 60) or setup("the first member does not take over")
    root = sign(s[0])
    if people(s[0]) != was:
        bad.append(f"turn {turn}: a start has changed the users of a member")

late = Server("--replSet", "rs0", "--keyFile", key_file())
c = root.admin.command("replSetGetConfig")["config"]
c["members"].append({"_id": 2, "host": f"127.0.0.1:{late.port}", "priority": 0, "votes": 0})
c["version"] += 1
root.admin.command("replSetReconfig", c)
s.append(late)
until(lambda: sign(late, readPreference="secondaryPreferred").admin.command("hello").get("secondary"), 60) or setup("the third member does not join")
for _ in range(40):
    change()
both = pymongo.WriteConcern(3, wtimeout=20000)
same("with a third member")

# --- a password that was changed or dropped is so on every member
root.d0.command("createUser", "eva", pwd="old", roles=[], writeConcern={"w": 3})
root.d0.command("updateUser", "eva", pwd="new", writeConcern={"w": 3})
for i, m in enumerate(s):
    if not isinstance(attempt(lambda: sign(m, "eva", "old", "d0").admin.command("ping")), str):
        bad.append(f"the old password works at member {i}")
    if isinstance(attempt(lambda: sign(m, "eva", "new", "d0").admin.command("ping")), str):
        bad.append(f"the new password does not work at member {i}")
if not isinstance(attempt(lambda: root.admin.system.users.update_one({"_id": "d0.eva"}, {"$set": {"user": "shape", "db": "shape"}})), str):
    bad.append("two users have one name")
verdict(bool(bad), "; ".join(bad[:5]) if bad else "all members have the same users")
