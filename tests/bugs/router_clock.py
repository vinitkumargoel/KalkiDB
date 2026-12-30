"""The cluster time of a set or a router whose members sign in with a key only moves by what they sign themselves: a client that sends a time of its own is answered, and changes nothing."""
import base64
from bson.timestamp import Timestamp
from lab import *

key = f"{HOME}/key"
with open(key, "w") as f:
    f.write(base64.b64encode(os.urandom(48)).decode())
os.chmod(key, 0o600)
config = Server("--configsvr", "--replSet", "config", "--keyFile", key)
config.ok({"replSetInitiate": {"_id": "config", "configsvr": True, "members": [{"_id": 0, "host": f"127.0.0.1:{config.port}"}]}})
if not until(lambda: config.run({"hello": 1}).get("isWritablePrimary"), 40):
    setup("no primary")
router = Server("--configdb", f"config/127.0.0.1:{config.port}", "--keyFile", key)
router.ok({"createUser": "boss", "pwd": "pw", "roles": ["root"]})
now = int(time.time())
times = {"no signature": {}, "a signature of zeros": {"signature": {"hash": bytes(20), "keyId": Int64(0)}}, "a signature with an odd key": {"signature": {"hash": os.urandom(20), "keyId": Int64(77)}}}
bad = []
for s, who in ((router, "router"), (config, "member")):
    for name, more in times.items():
        for cmd in ({"hello": 1}, {"ping": 1}):
            r = s.run({**cmd, "$clusterTime": {"clusterTime": Timestamp(now + 300 * 86400, 1), **more}})
            t = s.run({"hello": 1})["$clusterTime"]["clusterTime"].time
            print(f"{who}, {name}, {next(iter(cmd))}: ok {r.get('ok')}, code {r.get('code')}, the clock is {t - now} s ahead")
            if t > now + 600:
                bad.append(f"{who}: {name}")
c = pymongo.MongoClient("127.0.0.1", router.port, username="boss", password="pw", directConnection=True)
with c.start_session() as s:   # a driver sends on what it was told, and that must be taken
    c.admin.command("ping", session=s)
    r = attempt(c.admin.command, "ping", session=s)
    print("a driver with the time it was told:", r if isinstance(r, str) else "ok")
    if isinstance(r, str):
        bad.append("the server's own time refused")
verdict(bool(bad), f"clocks that a client could move: {bad}")
