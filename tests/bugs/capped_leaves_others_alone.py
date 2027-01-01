"""A collection that becomes capped takes nothing from another collection and drops none, and one that was cut short leaves nothing behind."""
from lab import *

s, bad = Server(), []
db = s.c.t
other = "tmp00000.convertToCapped.c"
def again(c):   # (places are used again, so its documents are copied)
    c.insert_many([{"_id": i} for i in range(3000)])
    c.delete_many({"_id": {"$lt": 2000}})
    time.sleep(1.2)
    c.insert_many([{"_id": i} for i in range(3000, 3500)])
again(db.c)
for docs in ([{"_id": "other"}], [{"_id": 3400, "other": 1}]):
    db[other].drop()
    db[other].insert_many(docs)
    db[other].create_index("ts", expireAfterSeconds=0)
    print("convert:", attempt(db.command, "convertToCapped", "c", size=10**6))
    how, mine = db.c.options(), [d["_id"] for d in db.c.find()]
    print(how, len(mine), "documents, indexes", list(db.c.index_information()), "others:", list(db[other].find()))
    if not how.get("capped") or sorted(mine, key=str) != sorted(list(range(2000, 3500)), key=str) or len(db.c.index_information()) > 1:
        bad.append("it is not what it was, and capped")
    if list(db[other].find()) != docs or len(db[other].index_information()) != 2:
        bad.append("another collection was changed")
    db.c.drop()
    again(db.c)
names = {"c", "big", other}
db.big.insert_many([{"_id": i} for i in range(60000)])
db.big.delete_many({"_id": {"$lt": 30000}})
time.sleep(1.2)
db.big.insert_many([{"_id": i} for i in range(60000, 90000)])
t = threading.Thread(target=lambda: attempt(db.command, "convertToCapped", "big", size=10**8))
seen = pymongo.MongoClient("127.0.0.1", s.port, directConnection=True).t
t.start()
cut = until(lambda: set(seen.list_collection_names()) - names or not t.is_alive(), 30)
print("while it runs:", cut)
s.kill()
t.join()
s.start()
left = set(s.c.t.list_collection_names()) - names
print("left after a kill:", left, s.c.t.big.count_documents({}))
if left:
    bad.append("a half filled collection is left")
if s.c.t.big.count_documents({}) != 60000:
    bad.append("documents are lost")
verdict(bool(bad), "; ".join(bad) if bad else "each keeps its own")
