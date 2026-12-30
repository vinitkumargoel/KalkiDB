"""A server that belongs to one set must not be taken over by another set of the same name: its data would go."""
from guarded import *

other = Server("--replSet", "rs0")
initiate([other])
other.ok({"insert": "c", "documents": [{"_id": i} for i in range(100)]}, "app")
time.sleep(1.1)
s = Server("--replSet", "rs0")
initiate([s])
s.ok({"insert": "c", "documents": [{"_id": "s"}]}, "app")
c = s.ok({"replSetGetConfig": 1})["config"]
c["version"] += 1
c["members"].append({"_id": 1, "host": f"127.0.0.1:{other.port}"})
r = s.run({"replSetReconfig": c})
print(r)
docs = other.c.get_database("app", read_preference=pymongo.ReadPreference.NEAREST).c
gone = until(lambda: attempt(docs.count_documents, {}) == 1, 10)
verdict(bool(gone), "its 100 documents were replaced by those of the other set" if gone else "it kept its data")
