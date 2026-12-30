"""dataSize through a router must ask for the right to read the collection, as a server without shards does."""
from guarded import *

with Guarded(1) as k:
    k.r.app.secret.insert_many([{"_id": i} for i in range(5)])
    k.user("low", {"role": "read", "db": "other"})
    r = wire(k.servers["router0"], "low").run({"dataSize": "app.secret", "keyPattern": {"_id": 1}, "min": {"_id": 1}, "max": {"_id": 3}}, "app")
    print(r)
    verdict(r["ok"] == 1, f"a user without rights on app learned of {r.get('numObjects')} documents between two keys")
