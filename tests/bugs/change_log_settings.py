"""The change log has the commands that change keys, plans, the profiler and sessions, whatever the names in them,
and not those that only look."""
import glob
from lab import *

s = Server("--auth")
s.c.admin.command("createUser", "boss", pwd="pw", roles=["root"])
c = pymongo.MongoClient("127.0.0.1", s.port, username="boss", password="pw", directConnection=True)
c.shop.orders.insert_one({"_id": 1, "a": 1})


def run(cmd, db="admin"):
    r = attempt(c[db].command, cmd)
    return r if isinstance(r, dict) else {"ok": 0, "errmsg": r}


made = {
    "manageApiKeys": {"manageApiKeys": "create", "label": "cash-desk", "access": [{"db": "shop", "level": "read"}]},
    "killAllSessions": {"killAllSessions": []},
}
bad, done = [], []
for name, cmd in made.items():
    r = run(cmd)
    (done if r.get("ok") == 1 else bad).append(name if r.get("ok") == 1 else f"{name}: {r.get('errmsg')}")
for name, cmd in {
    "profile": {"profile": 2},
    "reIndex": {"reIndex": "orders"},
    "planCacheSetFilter": {"planCacheSetFilter": "orders", "query": {"a": 1}, "indexes": [{"a": 1}]},
    "planCacheClearFilters": {"planCacheClearFilters": "orders"},
    "cloneCollectionAsCapped": {"cloneCollectionAsCapped": "orders", "toCollection": "capped", "size": 4096},
}.items():
    r = run(cmd, "shop")
    (done if r.get("ok") == 1 else bad).append(name if r.get("ok") == 1 else f"{name}: {r.get('errmsg')}")
if bad:
    setup(f"{bad}")
for cmd, d in (({"manageApiKeys": "list"}, "admin"), ({"profile": -1}, "shop"), ({"validate": "orders"}, "shop"), ({"planCacheListFilters": "orders"}, "shop")):
    if run(cmd, d)["ok"] != 1:
        setup(f"{cmd}: {run(cmd, d)}")
for cmd in ({"createUser": "app.someone", "roles": []}, {"dropUser": "app.someone"}):
    if run(cmd, "$external")["ok"] != 1:
        setup(f"{cmd}")
done += ["dropUser"]
time.sleep(.5)
said = [d for f in glob.glob(s.dir + "/changes/*") for d in bson.decode_all(open(f, "rb").read())]
for d in said:
    print({k: d[k] for k in ("did", "on", "what", "via") if k in d})
names = [d["did"] for d in said]
missing = [n for n in done if n not in names]
extra = ["the role of a key"] * ("createRole" in names) + [n for n in ("validate", "planCacheListFilters") if n in names] + ["profile -1"] * (names.count("profile") > 1) + ["keys listed"] * (names.count("manageApiKeys") > 1)
verdict(bool(missing or extra), f"not noted: {missing}, noted in vain: {extra}" if missing or extra else "all is there")
