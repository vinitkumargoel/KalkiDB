"""A member that has no users of its own yet (an arbiter, or one that still copies) belongs to a set that has: who has not signed in there
must not change the set's configuration."""
from lab import *

key = f"{HOME}/key"
with open(key, "w") as f:
    f.write("abcdef")
os.chmod(key, 0o600)
all = [Server("--replSet", "rs0", "--keyFile", key) for _ in range(3)]


def config(version, first):
    return {"_id": "rs0", "version": version, "members": [{"_id": i, "host": f"127.0.0.1:{s.port}", "priority": [first, 1, 0][i], "arbiterOnly": i == 2} for i, s in enumerate(all)]}


all[0].ok({"replSetInitiate": config(1, 2)})
until(lambda: primary(all[0])) or setup("no primary")
all[0].ok({"createUser": "boss", "pwd": "pw", "roles": ["root"]})
until(lambda: all[2].run({"hello": 1}).get("arbiterOnly")) or setup("no arbiter")
refused = all[1].run({"replSetReconfig": config(1000, 3), "force": True})
if refused.get("code") != 13:
    until(lambda: all[1].run({"replSetReconfig": config(1000, 3), "force": True}).get("code") == 13, 20) or setup(f"the second member never has the users: {refused}")
r = all[2].run({"replSetReconfig": config(5000, 1), "force": True})
verdict(r.get("code") != 13, f"an arbiter answers a reconfiguration without a sign-in with {r.get('codeName') or 'ok: ' + str(r['ok'])}")
