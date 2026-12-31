"""An index with prepareUnique refuses a key that is there already, in a transaction too. The server has to outlive the commit.
readWrite on one database is all that this takes."""
from lab import *
import common.wire

key = os.path.join(HOME, "key")
with open(key, "w") as f:
    f.write("a" * 64)
os.chmod(key, 0o600)
s = Server("--replSet", "rs0", "--auth", "--keyFile", key)
initiate([s])
s.c.admin.command("createUser", "boss", pwd="pw", roles=["root"])
boss = pymongo.MongoClient("127.0.0.1", s.port, username="boss", password="pw", directConnection=True)
boss.admin.command("createUser", "u", pwd="pw", roles=[{"role": "readWrite", "db": "t"}])
w = common.wire.Wire(s.port, ("u", "pw"), 10)


def ok(cmd):
    r = w.run({**cmd, "$db": "t"})
    if r["ok"] != 1 or "writeErrors" in r:
        setup(r)


ok({"createIndexes": "c", "indexes": [{"key": {"u": 1}, "name": "u", "prepareUnique": True}]})
ok({"insert": "c", "documents": [{"_id": 1, "u": 5}]})
txn = {"lsid": lsid(), "txnNumber": Int64(1), "autocommit": False}
r = w.run({"insert": "c", "documents": [{"_id": 2, "u": 5}], "startTransaction": True, "$db": "t", **txn})
if r["ok"] != 1 or "writeErrors" in r:
    verdict(False, "the statement is refused, as outside a transaction")
try:
    r = w.run({"commitTransaction": 1, "$db": "admin", **txn})
except common.wire.Lost:
    s.p.wait(20)
    said = next((x for x in s.log().splitlines() if x.startswith("fatal")), "?")
    print("it starts again:", s.start())
    verdict(True, f"the server ended at the commit: {said}")
verdict(r["ok"] == 1, f"the commit said {r.get('errmsg', 'ok')}")
