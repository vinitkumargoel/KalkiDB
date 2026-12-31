"""When a shard changes its primary, a router must not hand "not primary" on to clients: drivers would take the router itself for gone, and stop using it for everybody."""
from pymongo import monitoring
from lab import *


class Heard(monitoring.ServerListener):
    unknown = 0

    def opened(self, e): pass

    def closed(self, e): pass

    def description_changed(self, e):
        self.unknown += e.new_description.server_type_name == "Unknown" and e.previous_description.server_type_name != "Unknown"


config = Server("--configsvr", "--replSet", "config")
initiate([config], "config", configsvr=True)
shard = [Server("--shardsvr", "--replSet", "s0") for _ in range(3)]
initiate(shard, "s0")
router = Server("--configdb", f"config/127.0.0.1:{config.port}")
router.c.admin.command("addShard", "s0/" + ",".join(f"127.0.0.1:{s.port}" for s in shard))
heard, stop, codes = Heard(), [], {}
k = pymongo.MongoClient("127.0.0.1", router.port, event_listeners=[heard], serverSelectionTimeoutMS=30000, retryWrites=False)
k.d.c.insert_many([{"_id": i} for i in range(3000)])


def write():
    while not stop:
        try:
            k.d.c.update_many({}, {"$inc": {"n": 1}})
        except pymongo.errors.PyMongoError as e:
            code = (getattr(e, "details", None) or {}).get("code")
            codes[code] = codes.get(code, 0) + 1


T = [threading.Thread(target=write) for _ in range(3)]
[t.start() for t in T]
for _ in range(2):
    time.sleep(1)
    attempt(next(s for s in shard if primary(s)).c.admin.command, "replSetStepDown", 3, secondaryCatchUpPeriodSecs=2)
    if not until(lambda: any(primary(s) for s in shard), 40):
        setup("no new primary")
time.sleep(1)
stop.append(1)
[t.join() for t in T]
print(f"errors by code: {codes}; the driver gave the router up {heard.unknown} times")
verdict(heard.unknown > 0 or 10107 in codes, "the router said that it is not primary itself")
