"""A secondary must refuse, ask for a read preference or run a command as MongoDB does. It took some for done that it cannot do."""
from lab import *
a, b = replset(2)
a.ok({"insert": "c", "documents": [{"_id": 1}], "writeConcern": {"w": 2}}, "db")
OK, ASK, NO = None, 13435, 10107
wrong = []
for cmd, db, code in (({"setUserWriteBlockMode": 1, "global": True}, "admin", NO), ({"setClusterParameter": {"defaultMaxTimeMS": {"readOperations": Int64(0)}}}, "admin", NO),
                      ({"removeQuerySettings": {"find": "c", "$db": "db"}}, "admin", NO), ({"dbCheck": "c"}, "db", NO), ({"setIndexCommitQuorum": "c", "indexNames": ["x"], "commitQuorum": 1}, "db", NO),
                      ({"planCacheClear": "c"}, "db", ASK), ({"planCacheSetFilter": "c", "query": {"a": 1}, "indexes": ["x"]}, "db", ASK), ({"planCacheClearFilters": "c"}, "db", ASK),
                      ({"collStats": "c"}, "db", OK), ({"dbStats": 1}, "db", OK), ({"dataSize": "db.c"}, "db", OK), ({"dbHash": 1}, "db", OK), ({"find": "c"}, "db", ASK)):
    r = b.run(cmd, db)
    print(next(iter(cmd)), r.get("code"), r.get("errmsg"))
    if r.get("code") != code: wrong.append(next(iter(cmd)))
verdict(bool(wrong), f"a secondary does otherwise for {wrong}")
