"""An index gets its first array while others read along it: each document is found, changed and deleted once. Two that build the same index don't meet."""
import random
from lab import *

s = Server("--replSet", "rs0")
s.ok({"replSetInitiate": {}})
if not until(lambda: primary(s), 30):
    setup("no primary")
keys, stop, gone, internal = [("a", 1), ("v", -1)], threading.Event(), [], []
def client():
    return pymongo.MongoClient("127.0.0.1", s.port, directConnection=True, retryWrites=False, serverSelectionTimeoutMS=5000).t
def run(what):
    db = client()
    while not stop.is_set():
        try:
            what(db)
        except pymongo.errors.ConnectionFailure as e:
            gone.append(str(e)[:100])
            stop.set()
        except pymongo.errors.PyMongoError as e:
            if "internal error" in str(e):
                internal.append(str(e)[:200])
def index(db):
    db.c.create_index(keys)
    time.sleep(random.random() / 200)
    db.c.drop_indexes()
def drop(db):
    db.c.drop()
    time.sleep(random.random() / 200)
def build(db):
    db.command("createIndexes", "big", indexes=[{"key": dict(keys), "name": "i"}])
    db.command("dropIndexes", "big", index="*")
def go(whats, seconds):
    stop.clear()
    all = [threading.Thread(target=run, args=(w,)) for w in whats]
    [t.start() for t in all]
    stop.wait(seconds)
    stop.set()
    [t.join() for t in all]
insert = lambda db: db.c.insert_one({"a": random.randrange(50), "v": [1, 2, 3]})
delete = lambda db: db.c.delete_many({"a": {"$lt": random.randrange(50)}})
go([insert] * 3 + [delete] * 3 + [index, drop], 15)
if gone:
    verdict(True, f"the server ended: {gone[0]}")
client().big.insert_many([{"a": i, "v": [1, 2, 3]} for i in range(30000)])
go([build] * 4, 20)
verdict(bool(gone or internal), f"{(gone + internal)[:1]}" if gone or internal else "all went on")
