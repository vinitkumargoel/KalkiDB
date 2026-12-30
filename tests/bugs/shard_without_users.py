"""The users of a sharded cluster are kept by its config servers, so a shard never has any. That must not leave it open to who is on its machine."""
from lab import *

key = f"{HOME}/key"
with open(key, "w") as f:
    f.write("abcdef")
os.chmod(key, 0o600)
config = Server("--configsvr", "--replSet", "config", "--keyFile", key)
initiate([config], "config", configsvr=True)
shard = Server("--shardsvr", "--replSet", "s0", "--keyFile", key)
initiate([shard], "s0")
router = Server("--configdb", f"config/127.0.0.1:{config.port}", "--keyFile", key)
router.ok({"createUser": "boss", "pwd": "pw", "roles": ["root"]})
boss = pymongo.MongoClient("127.0.0.1", router.port, username="boss", password="pw", directConnection=True)
boss.admin.command("addShard", f"s0/127.0.0.1:{shard.port}")
r = shard.run({"createUser": "other", "pwd": "pw", "roles": ["root"]})
verdict(r["ok"] == 1, "whoever is on the shard's machine makes a user with all rights to its data" if r["ok"] else f"refused: {r['codeName']}")
