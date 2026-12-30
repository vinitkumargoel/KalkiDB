"""usage: index_regex.py <mongodb port> <kalkidb port>     Ends with 1 while the fault is there.
A regular expression on an indexed field: MongoDB tests it on the keys and reads only the documents that match, KalkiDB reads every document between the bounds."""
import json, sys, time
import pymongo

N, SIZE = 20000, 5000
FIELDS = {f"field{i}": {"value": i, "name": f"something {i}"} for i in range(40)}  # Appsmith's documents have about as many
rows, bad = {}, False
for who, p in zip(("MongoDB", "KalkiDB"), sys.argv[1:3]):
    c = pymongo.MongoClient("127.0.0.1", int(p), directConnection=True).index_regex.apps
    c.drop()
    for i in range(0, N, 500):
        c.insert_many([{"name": f"App {j % 1000:04d}", "ws": j % 5, "deleted": False, "in": {"name": f"App {j % 1000:04d}"}, "dsl": "x" * SIZE, **FIELDS} for j in range(i, i + 500)])

    def ask(label, q, sort=None):
        def cur():
            x = c.find(q, {"_id": 1})
            return x.sort(sort) if sort else x
        ms = []
        for _ in range(5):
            t = time.perf_counter()
            n = len(list(cur()))
            ms.append(1000 * (time.perf_counter() - t))
        s = cur().explain()["executionStats"]
        rows.setdefault(label, []).append((n, s["totalKeysExamined"], s["totalDocsExamined"], min(ms)))
    rx = {"$regex": ".*\\QApp 0007\\E.*", "$options": "i"}
    ask("no index", {"name": rx})
    c.create_index([("name", 1), ("deleted", 1)])
    ask("index on name, deleted", {"name": rx})
    ask("Appsmith's search: also not deleted, sorted", {"$and": [{"name": rx}, {"$or": [{"deleted": {"$exists": False}}, {"deleted": False}]}, {"deletedAt": None}]}, [("ws", -1)])
    ask("begins with a fixed text: ^App 00.7", {"name": {"$regex": "^App 00.7"}})
    ask("no letters matter: ^App 0007$, i", {"name": {"$regex": "^App 0007$", "$options": "i"}})
    c.create_index([("ws", 1), ("in.name", 1)])
    ask("second field of an index, a dotted one", {"ws": 2, "in.name": rx})
    c.create_index([("ws", 1), ("name", 1)])
    ask("second field of an index", {"ws": 2, "name": rx})
    c.database.client.drop_database("index_regex")
print(f"{'':46}{'documents found':>16}{'keys read':>18}{'documents read':>18}{'milliseconds':>18}\n{'':46}{'':>16}" + f"{'MongoDB':>9}{'KalkiDB':>9}" * 3)
for k, (m, o) in rows.items():
    print(f"{k:46}{m[0]:8}{o[0]:8}" + f"{m[1]:9}{o[1]:9}{m[2]:9}{o[2]:9}{m[3]:9.1f}{o[3]:9.1f}")
    bad |= m[0] != o[0] or k != "no index" and o[2] > 2 * m[2] + 100
sys.exit(bad)
