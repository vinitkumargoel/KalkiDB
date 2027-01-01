"""Which process a member is, it only says to the others of its set."""
from lab import *

key = f"{HOME}/key"
with open(key, "w") as f:
    f.write("bWVtYmVycyBvbmx5" * 4)
os.chmod(key, 0o600)
a, b = (Server("--replSet", "rs0", "--keyFile", key) for _ in range(2))
r = a.run({"_isSelf": 1})
print(r)
a.ok({"replSetInitiate": {"_id": "rs0", "members": [{"_id": i, "host": f"127.0.0.1:{s.port}", "priority": 2 - i} for i, s in enumerate((a, b))]}})
both = until(lambda: a.run({"hello": 1}).get("isWritablePrimary") and b.run({"hello": 1}).get("secondary"), 30)
verdict("id" in r or not both, "they find each other" if both else "the set does not come up")
