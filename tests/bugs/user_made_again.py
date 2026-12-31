"""A user who was dropped and made again under the same name is another one: cursors and transactions of the first are not theirs."""
from lab import *

s = Server("--auth", "--replSet", "rs0", "--keyFile", os.path.join(HOME, "key"), start=False)
with open(os.path.join(HOME, "key"), "w") as f:
    f.write("a" * 64)
os.chmod(os.path.join(HOME, "key"), 0o600)
if not s.start():
    setup(s.log()[-800:])
s.ok({"replSetInitiate": {"_id": "rs0", "members": [{"_id": 0, "host": f"127.0.0.1:{s.port}"}]}})
until(lambda: primary(s))
s.c.admin.command("createUser", "boss", pwd="pw", roles=["root"])
def client(u): return pymongo.MongoClient("127.0.0.1", s.port, username=u, password="pw", directConnection=True, retryWrites=False)
boss = client("boss")
boss.t.c.insert_many([{"_id": i} for i in range(10)])
roles = ["readWriteAnyDatabase"]
boss.admin.command("createUser", "u", pwd="pw", roles=roles)
import common.wire
def signed(): return common.wire.Wire(s.port, ("u", "pw"), 10)
old = signed()
one, two = lsid(), lsid()
cur = old.run({"find": "c", "batchSize": 2, "lsid": one, "$db": "t"})["cursor"]["id"]
txn = {"lsid": two, "txnNumber": Int64(1), "autocommit": False}
old.run({"insert": "c", "documents": [{"_id": "of the first"}], "startTransaction": True, "$db": "t", **txn})
boss.admin.command("dropUser", "u")
for cmd in ({"find": "c", "$db": "t"}, {"getMore": Int64(cur), "collection": "c", "lsid": one, "$db": "t"}, {"commitTransaction": 1, "$db": "admin", **txn}):
    r = old.run(cmd)
    print("dropped:", next(iter(cmd)), r.get("errmsg", "ok"))
    if r["ok"] == 1: verdict(True, "a dropped user goes on")
boss.admin.command("createUser", "u", pwd="pw", roles=roles)
print("made again, old connection:", old.run({"find": "c", "$db": "t"}).get("errmsg", "ok"))
new = signed()
bad = []
r = new.run({"getMore": Int64(cur), "collection": "c", "batchSize": 2, "lsid": one, "$db": "t"})
print("getMore:", r.get("errmsg", "ok"))
if r["ok"] == 1: bad.append("reads on with the cursor")
r = new.run({"commitTransaction": 1, "$db": "admin", **txn})
print("commit:", r.get("errmsg", "ok"))
if r["ok"] == 1: bad.append("commits the transaction")
verdict(bool(bad), "the new user " + " and ".join(bad) + " of the one who was dropped" if bad else "neither goes on")
