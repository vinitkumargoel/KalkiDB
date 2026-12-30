"""Two kinds of query for which KalkiDB reads most of a collection and MongoDB a few documents.
usage: index_choice.py [port of MongoDB] [port of KalkiDB]     needs pymongo; ends with 1 while KalkiDB reads many more"""
import sys
from pymongo import MongoClient

N = 100_000
docs = [{"_id": i, "room": "big" if i % 10 < 8 else f"r{i % 997}", "active": i % 20 != 0, "kind": "bot" if i % 10_000 == 0 else "user"} for i in range(N)]
for i in range(0, N, 10_000):  # 10 of 100,000 have these, as few messages start a discussion
    docs[i] |= {"disc": f"d{i}", "pin": True}
QUERIES = {
    "1. equality and $exists, sparse index": {"room": "big", "disc": {"$exists": True}},
    "1. equality and $ne: null, sparse index": {"room": "big", "disc": {"$ne": None}},
    "2. equality and a rare $or": {"active": True, "$or": [{"kind": "bot"}, {"pin": True}]},
    "fine: equality and $gt, sparse index": {"room": "big", "disc": {"$gt": ""}},
    "fine: $exists alone": {"disc": {"$exists": True}},
}
ports = [int(p) for p in sys.argv[1:3]] or [27018, 27019]
read = []
for port in ports:
    client = MongoClient("127.0.0.1", port, directConnection=True)
    c = client["repro_index_choice"]["c"]
    c.drop()
    c.insert_many(docs)
    for key in ("room", "active", "kind"):
        c.create_index(key)
    for key in ("disc", "pin"):
        c.create_index(key, sparse=True)
    read.append([c.find(q).explain()["executionStats"]["totalDocsExamined"] for q in QUERIES.values()])
    client.drop_database("repro_index_choice")
print(f"{'documents read':42}{'MongoDB':>9}{'KalkiDB':>9}")
for name, a, b in zip(QUERIES, *read):
    print(f"{name:42}{a:9,}{b:9,}{'   <-- bug' if b > 10 * a + 100 else ''}")
sys.exit(any(b > 10 * a + 100 for a, b in zip(*read)))
