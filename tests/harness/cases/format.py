"""One case for each thing that the format can express, as an example and to test the harness itself."""
from bson import Int64
from lib import Ref

RW = {"area": "Reading and writing"}
CASES = [
    {**RW, "feature": "getMore", "name": "format: a cursor id from an earlier step", "setup": {"c": [{"_id": i} for i in range(5)]},
     "steps": [{"run": {"find": "c", "batchSize": 2, "sort": {"_id": 1}}, "as": "f"}, {"getMore": Ref("f.cursor.id"), "collection": "c"}]},
    {**RW, "feature": "find", "name": "format: the same documents with every hint", "unordered": True,
     "setup": {"c": {"docs": [{"_id": i, "a": i % 3, "b": i % 5} for i in range(60)], "indexes": [{"key": {"a": 1}, "name": "a"}, {"key": {"b": -1}, "name": "b"}]}},
     "steps": [{"run": {"find": "c", "filter": {"a": 1, "b": {"$gt": 1}}, "hint": h, "batchSize": 3}, "all": True, "same": "q"} for h in ("a", "b", "_id_", {"$natural": 1})]},
    {**RW, "feature": "insert", "name": "format: a step that MongoDB refuses", "fails": True, "steps": [{"insert": "c", "documents": []}, {"insert": "c", "documents": [{"a": 1}]}]},
    {**RW, "feature": "killCursors", "name": "format: two connections and a background step", "setup": {"c": {"options": {"capped": True, "size": 4096}, "docs": [{"_id": 1}]}},
     "steps": [{"run": {"insert": "c", "documents": [{"_id": 2}]}, "client": "b", "background": True, "as": "x"}, {"join": "x"}, {"count": "c"}]},
    {"area": "Index types and options", "feature": "Expiring (TTL)", "name": "format: wait until", "setup": {"c": {"docs": [{"_id": 1, "d": __import__("datetime").datetime(2020, 1, 1)}], "indexes": [{"key": {"d": 1}, "name": "d", "expireAfterSeconds": 1}]}},
     "steps": [{"run": {"count": "c"}, "until": {"n": 0}}]},
    {"area": "Other commands", "feature": "renameCollection", "name": "format: the case's database by name", "setup": {"a": [{"_id": Int64(1)}]}, "steps": [{"renameCollection": "@db.a", "to": "@db.b", "$db": "admin"}]},
    {"area": "Users and security", "feature": "Built-in role: read", "name": "format: a signed-in user", "on": "auth", "fails": True, "setup": {"c": [{"_id": 1}]},
     "steps": [{"createUser": "u", "pwd": "pw", "roles": ["read"]}, {"run": {"find": "c"}, "client": "u", "user": ("u", "pw", "@db")}, {"run": {"insert": "c", "documents": [{"_id": 2}]}, "client": "u"},
               {"run": {"find": "c"}, "client": "nobody", "user": None}, {"run": {"find": "c"}, "client": "wrong", "user": ("u", "no", "@db")}, {"run": {"usersInfo": 1}, "sets": ["users.*.roles", "users.*.mechanisms"], "ignore": ["users.*.userId"]}]},
    {"area": "Reading and writing", "feature": "insert", "name": "format: written data outlives a killed server", "alone": True,
     "steps": [{"insert": "c", "documents": [{"_id": 1}], "writeConcern": {"w": 1, "j": True}}, {"restart": "kill"}, {"find": "c"}]},
    {**RW, "feature": "find", "name": "format: a function", "call": lambda x: [x.db.c.insert_one({"_id": 1}).acknowledged, x.db.c.find_one(), x.run({"count": "c"})["n"]]},
]
