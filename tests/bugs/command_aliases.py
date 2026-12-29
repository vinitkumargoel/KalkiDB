"""An older name of a command must do all that its present name does: options, rights, counters and what it refuses."""
from lab import *
U = Binary(b"x" * 16, 4)
wrong = []


def same(old, new, more, db="db", server=None):
    a, b = [(server or s).run({n: 1 if n.lower().startswith("db") else "c", **more}, db) for n in (old, new)]
    if (a.get("code"), a.get("errmsg")) != (b.get("code"), b.get("errmsg")):
        wrong.append(old)
        print(old, more, "\n  ", a.get("errmsg", "ok"), "\n  ", b.get("errmsg", "ok"))


a, b = replset(2)
s = a
a.ok({"insert": "c", "documents": [{"_id": 1}], "writeConcern": {"w": 2}}, "db")
same("collstats", "collStats", {"unknown": 1})
same("dbstats", "dbStats", {"unknown": 1})
same("deleteIndexes", "dropIndexes", {"index": "x", "collectionUUID": U})
same("deleteIndexes", "dropIndexes", {"index": "x", "collectionUUID": 3})
same("findandmodify", "findAndModify", {"unknown": 1})
mr = {"map": "function() { emit(1, 1) }", "reduce": "function(k, v) { return 1 }", "out": {"inline": 1}}
same("mapreduce", "mapReduce", mr, server=b)   # a secondary has to be asked for
r = a.run({"findandmodify": "c", "query": {}, "remove": True, "apiVersion": "1", "apiStrict": True}, "db")
if "use 'findAndModify' instead" not in r.get("errmsg", ""):
    wrong.append("apiStrict")
    print(r)
count = lambda: a.ok({"serverStatus": 1})["metrics"]["commands"]["findAndModify"]["total"]
before = count()
a.ok({"findandmodify": "c", "query": {"_id": 5}, "remove": True}, "db")
if count() != before + 1:
    wrong.append("counter")
    print("not counted")
verdict(bool(wrong), f"older names that behave differently: {wrong}")
