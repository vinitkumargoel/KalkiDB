"""Transactions, retryable writes, sessions and snapshot reads, command by command."""
import random
from bson import Binary, Int64, Timestamp
from lib import Ref

CASES = []
LARGE = "Large features and tools"
C = [{"_id": i, "a": i, "u": i} for i in range(5)]


def case(feature, name, *steps, setup=None, sessions="s", on="replset", **o):
    """sessions: one letter each. They are started by the server, so every run has new ones."""
    start = [{"run": {"startSession": 1}, "as": s, "only": ["ok"]} for s in sessions]
    CASES.append({"area": LARGE, "feature": feature, "name": name, "on": on, "setup": {"c": C} if setup is None else setup, "steps": [*start, *steps], **o})


def T(cmd, n=1, s="s", start=False, **step):
    """A command inside transaction n of session s; start: it is the first one."""
    more = {"startTransaction": True} if start else {}
    return {"run": {**cmd, "lsid": Ref(f"{s}.id"), "txnNumber": Int64(n), **more, "autocommit": False}, "client": s, **step}


def B(cmd, n=1, s="s", **step):
    return T(cmd, n, s, True, **step)


def commit(n=1, s="s", wc=None, **step):
    return T({"commitTransaction": 1, "$db": "admin", **({"writeConcern": wc} if wc else {})}, n, s, **step)


def abort(n=1, s="s", **step):
    return T({"abortTransaction": 1, "$db": "admin"}, n, s, **step)


def no(step):
    """MongoDB refuses this step."""
    return {**(step if "run" in step else {"run": step}), "fails": True}


def find(q=None, **o):
    return {"find": "c", "filter": q or {}, "sort": {"_id": 1}, **o}


def upd(q, u, **o):
    return {"update": "c", "updates": [{"q": q, "u": u, **o}]}


def ins(*d, c="c"):
    return {"insert": c, "documents": list(d)}


def dele(q, limit=0):
    return {"delete": "c", "deletes": [{"q": q, "limit": limit}]}


def fam(q, **o):
    return {"findAndModify": "c", "query": q, **o}


INC = {"$inc": {"a": 10}}
TX = "Transactions"

# ---- what is seen, inside and outside
case(TX, "seen inside, not outside, until the commit", B(ins({"_id": 9})), T(upd({"_id": 1}, INC)), T(dele({"_id": 2})), T(find()), find(), commit(), find())
case(TX, "abort undoes insert, update, delete and upsert", B(ins({"_id": 9})), T(upd({"_id": 1}, INC)), T(dele({"_id": 2})), T(upd({"_id": 77}, INC, upsert=True)), T(find()), abort(), find())
case(TX, "a transaction sees one moment", B(find()), upd({"_id": 1}, INC), ins({"_id": 9}), dele({"_id": 3}), T(find()), T({"aggregate": "c", "pipeline": [{"$group": {"_id": None, "s": {"$sum": "$a"}, "n": {"$sum": 1}}}], "cursor": {}}), commit(), find())
case(TX, "reads through an index see the transaction's own changes", B(upd({"a": {"$gte": 2}}, {"$inc": {"a": -2}}, multi=True)), T(ins({"_id": 9, "a": 0})), T(find({"a": 0}, hint="a_1")), T(find({"a": {"$gte": 0}}, hint="a_1", projection={"a": 1})), find({"a": 0}, hint="a_1"), commit(), find({"a": 0}, hint="a_1"),
     setup={"c": {"docs": C, "indexes": [{"key": {"a": 1}, "name": "a_1"}]}})
case(TX, "a collection read backwards while it is empty, and with the transaction's own documents", B({"find": "d", "sort": {"$natural": -1}}), T(ins({"_id": 1}, {"_id": 2}, c="d")), T({"find": "d", "sort": {"$natural": -1}}), T({"find": "d", "sort": {"$natural": 1}}), commit(), setup={"d": []})
case(TX, "a document changed many times", B(ins({"_id": 9, "a": 1})), *[T(upd({"_id": 9}, {"$inc": {"a": 1}, "$push": {"l": i}})) for i in range(5)], T(dele({"_id": 9})), T(ins({"_id": 9, "a": "back"})), T(find({"_id": 9})), commit(), find({"_id": 9}))
case(TX, "an update that depends on earlier ones", B(upd({}, {"$inc": {"a": 1}}, multi=True)), T(upd({"a": 3}, [{"$set": {"b": {"$multiply": ["$a", 2]}}}])), T(upd({"b": 6}, {"$unset": {"a": 1}})), commit(), find())
case(TX, "several collections and databases", B(ins({"_id": 1}, c="d")), T({**ins({"_id": 1}, c="e"), "$db": "@db_2"}), T({"find": "e", "$db": "@db_2"}), {"find": "e", "$db": "@db_2"}, commit(), {"find": "e", "$db": "@db_2"}, find(), setup={"c": C, "d": []})
case(TX, "two sessions change different documents", B(upd({"_id": 1}, INC), s="s"), B(upd({"_id": 2}, INC), s="t"), T(find(), s="s"), T(find(), s="t"), commit(s="t"), T(find(), s="s"), commit(s="s"), find(), sessions="st")
many = lambda n: {"update": "c", "updates": [{"q": {"_id": 1}, "u": INC}] * n}
case(TX, "old versions of a much changed document, while older ones are forgotten", B(find()), many(6000), dele({"_id": 2}), ins({"_id": 2, "a": 7}), B(find(), s="t"), many(6000), dele({"_id": 2}), ins({"_id": 2, "a": 8}),
     T(find()), abort(), *[x for _ in range(4) for x in (many(1), T(find(), s="t"), T(find({"_id": 2}), s="t"))], {"sleep": 1.5}, T(find(), s="t"), abort(s="t"), many(300), {"sleep": 1.5}, find(), sessions="st")
case(TX, "write skew is allowed", B(find({"_id": {"$in": [1, 2]}})), B(find({"_id": {"$in": [1, 2]}}), s="t"), T(upd({"_id": 1}, INC)), T(upd({"_id": 2}, INC), s="t"), commit(), commit(s="t"), find(), sessions="st")
case(TX, "one after the other in a session", *[x for n in range(1, 6) for x in (B(upd({"_id": 1}, INC), n), T(ins({"_id": 100 + n}), n), commit(n) if n % 2 else abort(n))], find())
case(TX, "nothing done and committed", B(find({"_id": 1})), commit(), commit())

# ---- every command
Q = {"_id": {"$gte": 1}}
case(TX, "aggregate, distinct, findAndModify and bulk writes", B({"aggregate": "c", "pipeline": [{"$match": Q}, {"$lookup": {"from": "d", "localField": "a", "foreignField": "_id", "as": "j"}}, {"$sort": {"_id": 1}}], "cursor": {}}), T({"distinct": "c", "key": "a", "query": Q}),
     T(fam({"_id": 1}, update=INC, new=True)), T(fam({"_id": 2}, remove=True)), T(fam({"_id": 50}, update=INC, upsert=True, new=True)), T({"insert": "d", "documents": [{"_id": 8}, {"_id": 9}], "ordered": False}),
     T({"update": "c", "updates": [{"q": {"_id": 3}, "u": INC}, {"q": {}, "u": {"$set": {"z": 1}}, "multi": True}]}), T({"delete": "c", "deletes": [{"q": {"_id": 4}, "limit": 1}, {"q": {"z": 5}, "limit": 0}]}), T(find()), commit(), find(), setup={"c": C, "d": [{"_id": 1, "x": 1}]})
case(TX, "bulkWrite over two collections", B({"bulkWrite": 1, "$db": "admin", "ops": [{"insert": 0, "document": {"_id": 9}}, {"update": 0, "filter": {"_id": 1}, "updateMods": INC}, {"delete": 1, "filter": {"_id": 1}}], "nsInfo": [{"ns": "@db.c"}, {"ns": "@db.d"}]}), find(), commit(), find(), setup={"c": C, "d": [{"_id": 1}]})
case(TX, "cursors over several batches", {**B(find(batchSize=2)), "as": "f"}, upd({"_id": 4}, INC), T({"getMore": Ref("f.cursor.id"), "collection": "c", "batchSize": 2}), T({"getMore": Ref("f.cursor.id"), "collection": "c"}), commit())
case(TX, "a cursor ends with its transaction", {**B(find(batchSize=2)), "as": "f"}, commit(), no({"getMore": Ref("f.cursor.id"), "collection": "c", "lsid": Ref("s.id")}), fails="maybe")
case(TX, "a cursor of a transaction is not for others", {**B(find(batchSize=2)), "as": "f"}, no({"getMore": Ref("f.cursor.id"), "collection": "c"}), no({"getMore": Ref("f.cursor.id"), "collection": "c", "lsid": Ref("t.id")}), T({"getMore": Ref("f.cursor.id"), "collection": "c"}), commit(), sessions="st")
case(TX, "a cursor from before is not for the transaction", {"run": {**find(batchSize=2), "lsid": Ref("s.id")}, "as": "f"}, B(find({"_id": 1})), no(T({"getMore": Ref("f.cursor.id"), "collection": "c"})), no(abort()))
case(TX, "killCursors inside", {**B(find(batchSize=2)), "as": "f"}, {**T({"killCursors": "c", "cursors": [Ref("f.cursor.id")]}), "only": ["ok"]}, T(find({"_id": 1})), commit())
for name, cmd in {
    "count": {"count": "c"}, "listCollections": {"listCollections": 1}, "listIndexes": {"listIndexes": "c"}, "listDatabases": {"listDatabases": 1, "$db": "admin"}, "drop": {"drop": "c"}, "dropDatabase": {"dropDatabase": 1}, "dropIndexes": {"dropIndexes": "c", "index": "*"},
    "renameCollection": {"renameCollection": "@db.c", "to": "@db.x", "$db": "admin"}, "collMod": {"collMod": "c"}, "collStats": {"collStats": "c"}, "dbStats": {"dbStats": 1}, "explain": {"explain": find()}, "mapReduce": {"mapReduce": "c", "map": "function(){emit(1,1)}", "reduce": "function(k,v){return 1}", "out": {"inline": 1}},
    "validate": {"validate": "c"}, "ping": {"ping": 1}, "hello": {"hello": 1}, "createUser": {"createUser": "u", "pwd": "p", "roles": []}, "convertToCapped": {"convertToCapped": "c", "size": 4096}, "serverStatus": {"serverStatus": 1}, "createIndexes, not empty": {"createIndexes": "c", "indexes": [{"key": {"a": 1}, "name": "a"}]},
    "$out": {"aggregate": "c", "pipeline": [{"$out": "o"}], "cursor": {}}, "$merge": {"aggregate": "c", "pipeline": [{"$merge": "o"}], "cursor": {}}, "$collStats": {"aggregate": "c", "pipeline": [{"$collStats": {"count": {}}}], "cursor": {}}, "$indexStats": {"aggregate": "c", "pipeline": [{"$indexStats": {}}], "cursor": {}},
    "$changeStream": {"aggregate": "c", "pipeline": [{"$changeStream": {}}], "cursor": {}}, "$currentOp": {"aggregate": 1, "pipeline": [{"$currentOp": {}}], "cursor": {}, "$db": "admin"}, "a write to config": {"insert": "x", "documents": [{"_id": 1}], "$db": "config"}, "a write to local": {"insert": "x", "documents": [{"_id": 1}], "$db": "local"}, "a write to a capped collection": {"insert": "cap", "documents": [{"_id": 1}]}, "a tailable cursor": {"find": "cap", "tailable": True}, "unknown command": {"frobnicate": 1}, "unacknowledged": {**ins({"_id": 9}), "writeConcern": {"w": 0}},
}.items():
    case(TX, f"not in a transaction: {name}", no(B(cmd)), no(commit()), setup={"c": C, "cap": {"options": {"capped": True, "size": 4096}}}, fails="maybe")
    case(TX, f"in the middle: {name}", B(ins({"_id": 9})), T(cmd, fails="maybe"), T(find({"_id": 9}), fails="maybe"), commit(fails="maybe"), find(), setup={"c": C, "cap": {"options": {"capped": True, "size": 4096}}}, fails="maybe")

case(TX, "a write to admin", B({"insert": "@db_x", "documents": [{"_id": 1}], "$db": "admin"}), T(ins({"_id": 9})), commit(), {"find": "@db_x", "$db": "admin"})
case(TX, "$where begins one", B(find({"$where": "this.a > 2"})), T(ins({"_id": 9, "a": 9})), T(find({"$where": "this.a > 2"})), commit())

# ---- collections and indexes made inside
case(TX, "create a collection and an index", B({"create": "n"}), T({"createIndexes": "n", "indexes": [{"key": {"a": 1}, "name": "a", "unique": True}]}), T(ins({"_id": 1, "a": 1}, c="n")), {"find": "n"}, commit(), {"find": "n", "hint": "a"}, {"listIndexes": "n"})
case(TX, "create and abort", B({"create": "n"}), T(ins({"_id": 1}, c="n")), abort(), {"listCollections": 1, "nameOnly": True}, ins({"_id": 2}, c="n"), {"find": "n"})
case(TX, "an insert makes the collection", B(ins({"_id": 1}, c="n")), T({"find": "n"}), commit(), {"find": "n"})
case(TX, "an upsert makes the collection", B({"update": "n", "updates": [{"q": {"_id": 1}, "u": INC, "upsert": True}]}), abort(), {"listCollections": 1, "nameOnly": True})
case(TX, "create one that exists", no(B({"create": "c"})), no(commit()))
case(TX, "two create the same", B(ins({"_id": 1}, c="n")), B(ins({"_id": 2}, c="n"), s="t", fails="maybe"), commit(), commit(s="t", fails="maybe"), {"find": "n"}, sessions="st")
case(TX, "a collection made after the transaction began", B(find()), {"create": "n"}, T({"find": "n"}, fails="maybe"), T(ins({"_id": 1}, c="n"), fails="maybe"), commit(fails="maybe"))

# ---- numbers and options
case(TX, "startTransaction without autocommit", no({**find(), "lsid": Ref("s.id"), "txnNumber": Int64(1), "startTransaction": True}))
case(TX, "autocommit true", no({**find(), "lsid": Ref("s.id"), "txnNumber": Int64(1), "startTransaction": True, "autocommit": True}))
case(TX, "startTransaction false", no({**find(), "lsid": Ref("s.id"), "txnNumber": Int64(1), "startTransaction": False, "autocommit": False}))
case(TX, "autocommit without a number", no({**find(), "lsid": Ref("s.id"), "startTransaction": True, "autocommit": False}))
case(TX, "a number without a session", no({**ins({"_id": 9}), "txnNumber": Int64(1)}), no({**find(), "txnNumber": Int64(1), "startTransaction": True, "autocommit": False}))
case(TX, "a negative number", no(B(find(), -1)))
case(TX, "a number of another type", no({**find(), "lsid": Ref("s.id"), "txnNumber": 1, "startTransaction": True, "autocommit": False}), no({**find(), "lsid": Ref("s.id"), "txnNumber": 1.5, "startTransaction": True, "autocommit": False}), fails="maybe")
case(TX, "an lsid that isn't one", no({**find(), "lsid": {"id": "x"}}), no({**find(), "lsid": 1}), no({**find(), "lsid": {"id": Binary(b"123", 4)}}), no({**find(), "lsid": {}}))
case(TX, "an older number", B(ins({"_id": 9}), 5), commit(5), no(B(ins({"_id": 10}), 4)), no(T(find(), 4)), no(commit(4)))
case(TX, "the same number again", B(ins({"_id": 9}), 5), no(B(ins({"_id": 10}), 5)), T(find({"_id": 9}), 5, fails="maybe"), commit(5, fails="maybe"), no(B(find(), 5)))
case(TX, "a higher number ends the open transaction", B(ins({"_id": 9}), 5), B(ins({"_id": 10}), 6), no(T(find(), 5)), no(commit(5)), commit(6), find())
case(TX, "a write outside with a higher number ends it", B(ins({"_id": 9}), 5), {**ins({"_id": 10}), "lsid": Ref("s.id"), "txnNumber": Int64(6)}, no(commit(5)), find())
case(TX, "a write outside with the same number", B(ins({"_id": 9}), 5), no({**ins({"_id": 10}), "lsid": Ref("s.id"), "txnNumber": Int64(5)}), commit(5, fails="maybe"), find())
case(TX, "a transaction with the number of a write", {**ins({"_id": 10}), "lsid": Ref("s.id"), "txnNumber": Int64(5)}, no(B(find(), 5)), B(find({"_id": 1}), 6), commit(6))
case(TX, "go on with one that never began", no(T(find())), no(commit()), no(abort()))
case(TX, "read concern on a later command", B(find()), no(T({**find(), "readConcern": {"level": "snapshot"}})), commit(fails="maybe"))
for level in ("local", "majority", "snapshot", "available", "linearizable", "nonsense"):
    case(TX, f"read concern {level}", B({**find(), "readConcern": {"level": level}}, fails="maybe"), T(upd({"_id": 1}, INC), fails="maybe"), commit(fails="maybe"), find(), fails="maybe")
# what a hinted index leaves out, or min and max do, stays out when others have written since
GAPS = {"c": {"docs": [{"_id": i, "b": i, **({"k": i} if i < 6 else {})} for i in range(12)], "indexes": [{"key": {"k": 1}, "name": "sparse", "sparse": True}, {"key": {"b": 1}, "name": "partial", "partialFilterExpression": {"k": {"$gte": 3}}}, {"key": {"b": 1, "_id": 1}, "name": "b_id"}]}}
for name, change in {"other keys": {**upd({}, {"$inc": {"b": 100}}, multi=True)}, "in the index now": upd({}, {"$set": {"k": 9}}, multi=True), "no longer in it": upd({}, {"$unset": {"k": 1}}, multi=True), "deletes": dele({})}.items():
    case(TX, f"hinted reads beside {name}", B(find({"_id": 1})), change, *[T(find(hint=h, **o)) for h, o in [("sparse", {}), ("partial", {}), ("b_id", {"min": {"b": 3, "_id": 0}, "max": {"b": 6, "_id": 0}}), ("b_id", {"min": {"b": 9, "_id": 0}})]],
         T(upd({"_id": 7}, {"$set": {"z": 1}}, hint="sparse")), T({"aggregate": "c", "pipeline": [{"$sort": {"b": -1}}], "cursor": {}, "hint": "partial"}), abort(), setup=GAPS)
    case(TX, f"its own {name} and hinted reads", B(find({"_id": 1})), T(change), *[T(find(hint=h, **o)) for h, o in [("sparse", {}), ("partial", {}), ("b_id", {"min": {"b": 3, "_id": 0}, "max": {"b": 106, "_id": 0}})]], commit(), setup=GAPS)
# the document is there, but not in the index: another one is made, once
case(TX, "an upsert by a hinted index that lacks the document", B(upd({"b": 7}, {"$inc": {"z": 1}})), T(upd({"b": 7}, {"$set": {"z": 5}, "$setOnInsert": {"_id": 99}}, upsert=True, hint="sparse")), T(find({"b": 7})), commit(), find({"b": 7}), setup=GAPS)
case(TX, "write concern on a command inside", no(B({**ins({"_id": 9}), "writeConcern": {"w": 1}})), no(commit()))
case(TX, "read preference secondary inside", B({**find(), "$readPreference": {"mode": "secondary"}}, fails="maybe"), commit(fails="maybe"), fails="maybe")
case(TX, "limits of maxTimeMS inside", B({**find(), "maxTimeMS": 10000}), T({"commitTransaction": 1, "maxTimeMS": 10000, "$db": "admin"}))

# ---- the end
case(TX, "commit twice", B(ins({"_id": 9})), commit(), commit(), commit(wc={"w": "majority"}), find())
case(TX, "abort twice", B(ins({"_id": 9})), abort(), no(abort()), find())
case(TX, "commit after abort", B(ins({"_id": 9})), abort(), no(commit()), find())
case(TX, "abort after commit", B(ins({"_id": 9})), commit(), no(abort()), find())
case(TX, "go on after commit and after abort", B(ins({"_id": 9})), commit(), no(T(find())), B(ins({"_id": 10}), 2), abort(2), no(T(find(), 2)))
case(TX, "commit in another database than admin", B(ins({"_id": 9})), no(T({"commitTransaction": 1})), commit(fails="maybe"))
case(TX, "commit and abort outside of a transaction", no({"commitTransaction": 1, "$db": "admin"}), no({"abortTransaction": 1, "$db": "admin"}), no({"commitTransaction": 1, "$db": "admin", "lsid": Ref("s.id"), "txnNumber": Int64(1)}))
case(TX, "commit with write concerns", *[x for n, wc in enumerate([{"w": 1}, {"w": "majority", "j": True}, {"w": "majority", "wtimeout": 1000}, {"w": 1, "j": False}, {"w": 0}, {"w": 3, "wtimeout": 200}, {"w": "nowhere"}], 1) for x in (B(ins({"_id": 100 + n}), n), commit(n, wc=wc, fails="maybe"))], find(), fails="maybe")
case(TX, "commit with a recovery token", B(ins({"_id": 9})), T({"commitTransaction": 1, "recoveryToken": {}, "$db": "admin"}), find())
case(TX, "unknown field in commit", B(ins({"_id": 9})), no(T({"commitTransaction": 1, "nonsense": 1, "$db": "admin"})), commit(fails="maybe"))

# ---- conflicts
S2 = dict(sessions="st")
for name, first, second in [("update and update", upd({"_id": 1}, INC), upd({"_id": 1}, INC)), ("update and delete", upd({"_id": 1}, INC), dele({"_id": 1})), ("delete and update", dele({"_id": 1}), upd({"_id": 1}, INC)), ("delete and delete", dele({"_id": 1}), dele({"_id": 1})), ("insert and insert", ins({"_id": 9}), ins({"_id": 9})),
                            ("findAndModify and update", fam({"_id": 1}, update=INC), upd({"_id": 1}, INC)), ("update and update of all", upd({"_id": 1}, INC), upd({}, INC, multi=True)), ("the same unique value", ins({"_id": 9, "u": 50}), ins({"_id": 10, "u": 50})), ("unique value freed by the other", dele({"_id": 1}), ins({"_id": 10, "u": 1})),
                            ("an update without effect", upd({"_id": 1}, {"$set": {"a": 1}}), upd({"_id": 1}, INC)), ("upsert and upsert", upd({"_id": 9}, INC, upsert=True), upd({"_id": 9}, INC, upsert=True)), ("a query that matched before", upd({"a": 1}, INC), upd({"a": 1}, INC))]:
    U = dict(S2, setup={"c": {"docs": C, "indexes": [{"key": {"u": 1}, "name": "u_1", "unique": True, "sparse": True}]}}, fails="maybe")
    case(TX, f"conflict: {name}, both open", B(first), B(second, s="t"), commit(), T(find(), s="t"), commit(s="t"), find(), **U)
    case(TX, f"conflict: {name}, the first committed", B(first), B(find(), s="t"), commit(), T(second, s="t"), T(find(), s="t"), commit(s="t"), find(), **U)
    case(TX, f"conflict: {name}, the first aborted", B(first), B(find(), s="t"), abort(), T(second, s="t"), commit(s="t"), find(), **U)
    case(TX, f"conflict: {name}, the first without a transaction", B(find(), s="t"), first, T(second, s="t"), commit(s="t"), find(), **U)
    case(TX, f"conflict: {name}, the second waits outside until the commit", B(first), {"run": second, "client": "w", "background": True, "as": "x"}, {"sleep": 0.3}, commit(), {"join": "x"}, find(), **U)
    case(TX, f"conflict: {name}, the second waits outside until the abort", B(first), {"run": second, "client": "w", "background": True, "as": "x"}, {"sleep": 0.3}, abort(), {"join": "x"}, find(), **U)
case(TX, "a write that waits for a transaction has a time limit", B(upd({"_id": 1}, INC)), no({**upd({"_id": 1}, INC), "maxTimeMS": 300}), commit(), find())
case(TX, "reads outside don't wait", B(upd({}, INC, multi=True)), find(), {**find(), "readConcern": {"level": "majority"}}, {"count": "c"}, commit())
# while a renameCollection waits, MongoDB itself sometimes refuses the next write with LockTimeout
for name, cmd in {"drop": {"drop": "c"}, "createIndexes": {"createIndexes": "c", "indexes": [{"key": {"a": 1}, "name": "a"}]}, "renameCollection": {"renameCollection": "@db.c", "to": "@db.x", "$db": "admin"}, "dropDatabase": {"dropDatabase": 1}, "collMod": {"collMod": "c", "validator": {"a": {"$lt": 100}}}}.items():
    case(TX, f"{name} waits for a transaction", B(upd({"_id": 1}, INC)), {"run": cmd, "client": "w", "background": True, "as": "x", "only": ["ok"]}, {"sleep": 0.3}, *([] if name == "renameCollection" else [T(upd({"_id": 2}, INC))]), commit(), {"join": "x"}, fails="maybe")
case(TX, "a collection dropped after the first read", B(find({"_id": 1}, limit=1)), {"drop": "d"}, T({"find": "d"}, fails="maybe"), T(ins({"_id": 1}, c="d"), fails="maybe"), commit(fails="maybe"), setup={"c": C, "d": [{"_id": 5}]})
case(TX, "createIndexes for what is there waits for nobody", {"createIndexes": "c", "indexes": [{"key": {"a": 1}, "name": "a"}]}, B(upd({"_id": 1}, INC)), {"createIndexes": "c", "indexes": [{"key": {"a": 1}, "name": "a"}], "maxTimeMS": 5000}, commit(), find())
case(TX, "an index made after the first read", B(find({"_id": 1})), {"createIndexes": "d", "indexes": [{"key": {"a": 1}, "name": "a"}]}, T(ins({"_id": 1, "a": 1}, c="d"), fails="maybe"), commit(fails="maybe"), setup={"c": C, "d": [{"_id": 5}]})

# ---- errors inside
case(TX, "a duplicate key ends it", B(ins({"_id": 9})), no(T(ins({"_id": 1}))), no(T(find())), no(commit()), find(), fails="maybe")
case(TX, "a duplicate key in an unordered insert ends it", B(ins({"_id": 9})), T({"insert": "c", "documents": [{"_id": 1}, {"_id": 10}], "ordered": False}, fails="maybe"), T(find(), fails="maybe"), commit(fails="maybe"), find(), fails="maybe")
case(TX, "a failing update ends it", B(ins({"_id": 9})), T(upd({"_id": 1}, {"$push": {"a": 1}}), fails="maybe"), T(find(), fails="maybe"), commit(fails="maybe"), find(), fails="maybe")
case(TX, "a command with a mistake", B(ins({"_id": 9})), no(T(find({"$nonsense": 1}))), T(find({"_id": 9}), fails="maybe"), commit(fails="maybe"), find(), fails="maybe")
case(TX, "a failing expression", B(ins({"_id": 9})), no(T({"aggregate": "c", "pipeline": [{"$project": {"x": {"$divide": [1, 0]}}}], "cursor": {}})), T(find({"_id": 9}), fails="maybe"), commit(fails="maybe"), find(), fails="maybe")
case(TX, "a document that the validator refuses", B(ins({"_id": 9, "a": 5})), T(ins({"_id": 10, "a": "x"}), fails="maybe"), commit(fails="maybe"), find(), setup={"c": {"options": {"validator": {"a": {"$type": "int"}}}, "docs": C}}, fails="maybe")
case(TX, "a first command that fails", no(B(ins({"_id": 1}), fails="maybe")), T(find(), fails="maybe"), B(ins({"_id": 9}), 2), commit(2), find(), fails="maybe")

# ---- sessions that end
case(TX, "killSessions ends it", B(ins({"_id": 9})), {"killSessions": [Ref("s.id")]}, no(commit()), find(), fails="maybe")
case(TX, "endSessions and an open transaction", B(ins({"_id": 9})), {"endSessions": [Ref("s.id")]}, {"sleep": 0.2}, commit(fails="maybe"), fails="maybe", state=False)
case(TX, "killAllSessions ends it", B(ins({"_id": 9})), {"killAllSessions": []}, no(commit()), find(), alone=True, fails="maybe")
case(TX, "the client goes away and another goes on", B(ins({"_id": 9})), {**commit(), "client": "other"}, find())
case(TX, "ends after transactionLifetimeLimitSeconds", {"run": {"setParameter": 1, "transactionLifetimeLimitSeconds": 1, "$db": "admin"}, "only": ["ok"]}, B(upd({"_id": 1}, INC)), {"sleep": 3}, no(commit()), upd({"_id": 1}, INC), find(), {"run": {"setParameter": 1, "transactionLifetimeLimitSeconds": 60, "$db": "admin"}, "only": ["ok"]}, alone=True)
case(TX, "waits for a structure change at most maxTransactionLockRequestTimeoutMillis", B(ins({"_id": 1}, c="d")), {"run": {"drop": "d"}, "client": "w", "background": True, "as": "x", "only": ["ok"]}, {"sleep": 0.3}, B(ins({"_id": 2}, c="d"), s="t", fails="maybe"), commit(), {"join": "x"}, sessions="st", setup={"c": C, "d": []}, fails="maybe")

# ---- a unique value that somebody else's open transaction moves or frees
SOME = {"partialFilterExpression": {"on": True}}
SWAP = {"update": "c", "updates": [{"q": {"_id": 0}, "u": {"$set": {"u": 90}}}, {"q": {"_id": 1}, "u": {"$set": {"u": 0}}}, {"q": {"_id": 0}, "u": {"$set": {"u": 1}}}]}
for kind, more in ("unique", {}), ("unique among some", SOME):
    held = {"c": {"docs": [{"_id": i, "u": i, "on": True} for i in range(3)] + [{"_id": 9, "on": True}], "indexes": [{"key": {"u": 1}, "name": "u_1", "unique": True, **more}]}}
    for what, first in ("swapped", SWAP), ("moved away", upd({"_id": 1}, {"$set": {"u": 50}})), ("deleted", dele({"_id": 1})), ("taken", ins({"_id": 5, "u": 7, "on": True})):
        v = 7 if what == "taken" else 1
        for how, second in ("an insert", ins({"_id": 6, "u": v, "on": True})), ("an update", upd({"_id": 9}, {"$set": {"u": v}})), ("a replacement", upd({"_id": 9}, {"_id": 9, "u": v, "on": True})):
            for end in commit, abort:
                case(TX, f"{kind} value {what} by another transaction, then {how} in one, {end.__name__}", B(first, s="t"), B(second, fails="maybe"), end(s="t"), commit(fails="maybe"), {**second, "maxTimeMS": 5000}, sessions="st", setup=held, fails="maybe")
                case(TX, f"{kind} value {what} by another transaction, then {how} without one, {end.__name__}", B(first, s="t"), {**second, "maxTimeMS": 200}, end(s="t"), {**second, "maxTimeMS": 5000}, sessions="t", setup=held, fails="maybe")

# ---- sizes
case(TX, "more than 16 MB in one", B(ins(*[{"_id": 100 + i, "p": "x" * 1_000_000} for i in range(12)])), T(ins(*[{"_id": 200 + i, "p": "y" * 1_000_000} for i in range(12)])), {"count": "c", "query": {"_id": {"$gte": 0}}}, commit(), {"aggregate": "c", "pipeline": [{"$group": {"_id": {"$strLenBytes": {"$ifNull": ["$p", ""]}}, "n": {"$sum": 1}}}, {"$sort": {"_id": 1}}], "cursor": {}}, state=False)
case(TX, "ten thousand changes in one", B(ins(*[{"_id": 1000 + i} for i in range(5000)])), T(upd({"_id": {"$gte": 1000}}, {"$set": {"z": 1}}, multi=True)), T(dele({"_id": {"$gte": 5000}})), commit(), {"count": "c", "query": {"z": 1}}, state=False)
case(TX, "after a kill: committed stays, open is gone", B(ins({"_id": 9})), commit(wc={"w": "majority", "j": True}), B(ins({"_id": 10}), 2), {"restart": "kill"}, {"run": {"hello": 1}, "until": {"isWritablePrimary": True}, "only": ["isWritablePrimary"]}, find(), commit(1), no(commit(2)), alone=True)
case(TX, "in serverStatus", {"run": {"serverStatus": 1, "$db": "admin"}, "only": ["transactions.currentOpen", "transactions.currentPrepared"]}, B(find()), {"run": {"serverStatus": 1, "$db": "admin"}, "only": ["transactions.currentOpen", "transactions.currentActive", "transactions.currentInactive"]}, commit(), {"run": {"serverStatus": 1, "$db": "admin"}, "only": ["transactions.currentOpen"]}, alone=True)
case(TX, "in $currentOp", B(ins({"_id": 9})), {"run": {"aggregate": 1, "pipeline": [{"$currentOp": {"idleSessions": True}}, {"$match": {"type": "idleSession", "transaction.parameters.txnNumber": 1}}, {"$project": {"type": 1, "active": 1, "transaction.parameters": 1, "_id": 0}}], "cursor": {}, "$db": "admin"}, "ignore": ["cursor.firstBatch.*.transaction.parameters.readConcern"]}, abort(), alone=True)

# ---- a server alone has none of this
for name, *steps in [("transaction", no(B(find()))), ("retryable write", no({**ins({"_id": 9}), "lsid": Ref("s.id"), "txnNumber": Int64(1)})), ("commit", no(commit()))]:
    case(TX, f"without a replica set: {name}", *steps, on="single")
for level in ("snapshot", "linearizable", "majority"):
    case("Snapshot reads" if level == "snapshot" else "Read and write concerns", f"read concern {level} without a replica set", {**find(), "readConcern": {"level": level}}, on="single", fails="maybe")

# ---- retryable writes
RW = "Retryable writes"


def R(cmd, n=1, **step):
    return {"run": {**cmd, "lsid": Ref("s.id"), "txnNumber": Int64(n)}, **step}


def twice(name, cmd, *more, between=(), **o):
    case(RW, name, R(cmd, fails="maybe"), *between, R(cmd, fails="maybe"), find(), *more, fails="maybe", **o)


twice("insert", ins({"_id": 9}, {"_id": 10}))
twice("update", upd({"_id": 1}, INC))
twice("update that matched nothing", upd({"_id": 99}, INC))
twice("update without effect", upd({"_id": 1}, {"$set": {"a": 1}}))
twice("replacement", upd({"_id": 1}, {"b": 1}))
twice("update by pipeline", upd({"_id": 1}, [{"$set": {"a": {"$add": ["$a", 1]}}}]))
twice("upsert", upd({"_id": 9}, INC, upsert=True))
twice("upsert with a new id", {"update": "c", "updates": [{"q": {"a": 999}, "u": {"$set": {"b": 1}}, "upsert": True}]})
twice("update of many is refused", upd({}, INC, multi=True))
twice("delete one", dele({"a": {"$gte": 0}}, 1))
twice("delete of many is refused", dele({}))
twice("several updates", {"update": "c", "updates": [{"q": {"_id": i}, "u": INC} for i in range(4)]})
twice("insert with a duplicate", ins({"_id": 9}, {"_id": 1}, {"_id": 10}))
twice("unordered insert with a duplicate", {"insert": "c", "documents": [{"_id": 9}, {"_id": 1}, {"_id": 10}], "ordered": False})
twice("the document changed meanwhile", upd({"_id": 1}, INC), between=[upd({"_id": 1}, {"$set": {"a": 0}})])
twice("the inserted document was deleted meanwhile", ins({"_id": 9}), between=[dele({"_id": 9})])
for name, o in {"new": dict(update=INC, new=True), "old": dict(update=INC), "remove": dict(remove=True), "upsert": dict(update=INC, upsert=True, new=True), "projection": dict(update=INC, fields={"a": 1, "_id": 0}, new=True)}.items():
    twice(f"findAndModify {name}", fam({"_id": 9 if name == "upsert" else 1}, **o), between=[upd({"_id": 1}, {"$set": {"a": 0, "late": 1}})])
twice("findAndModify that matched nothing", fam({"_id": 99}, update=INC))
twice("bulkWrite", {"bulkWrite": 1, "$db": "admin", "ops": [{"insert": 0, "document": {"_id": 9}}, {"update": 0, "filter": {"_id": 1}, "updateMods": INC}, {"delete": 0, "filter": {"_id": 2}}], "nsInfo": [{"ns": "@db.c"}]})
case(RW, "a part was done before", R({**ins({"_id": 9}), "stmtIds": [0]}), R({**ins({"_id": 9}, {"_id": 10}, {"_id": 11}), "stmtIds": [0, 1, 2]}), find())
case(RW, "stmtId", R({**upd({"_id": 1}, INC), "stmtId": 5}), R({**upd({"_id": 1}, INC), "stmtId": 6}), R({**upd({"_id": 1}, INC), "stmtId": 5}), find())
case(RW, "stmtIds of the wrong count", no(R({**ins({"_id": 9}, {"_id": 10}), "stmtIds": [1]})))
case(RW, "an older number", R(ins({"_id": 9}), 5), no(R(ins({"_id": 10}), 4)), find())
case(RW, "another kind of command with the same number", R(ins({"_id": 9})), R(upd({"_id": 1}, INC), fails="maybe"), R(fam({"_id": 1}, update=INC), fails="maybe"), find(), fails="maybe")
case(RW, "a changed findAndModify with the same number", R(fam({"_id": 1}, update=INC)), R(fam({"_id": 1}, remove=True), fails="maybe"), R(fam({"_id": 1}, update=INC, new=True), fails="maybe"), find(), fails="maybe")
case(RW, "commands that can't be repeated", no(R(find())), no(R({"create": "n"})), no(R({"drop": "c"})), no(R({"ping": 1})), no(R({"aggregate": "c", "pipeline": [], "cursor": {}})), fails="maybe")
case(RW, "without acknowledgement", R({**ins({"_id": 9}), "writeConcern": {"w": 0}}, fails="maybe"), {"sleep": 0.2}, find(), fails="maybe")
case(RW, "after a kill", R({**upd({"_id": 1}, INC), "writeConcern": {"w": "majority", "j": True}}, 7), R({**fam({"_id": 2}, update=INC, new=True), "writeConcern": {"w": "majority", "j": True}}, 8), {"restart": "kill"}, {"run": {"hello": 1}, "until": {"isWritablePrimary": True}, "only": ["isWritablePrimary"]}, R(fam({"_id": 2}, update=INC, new=True), 8), no(R(upd({"_id": 1}, INC), 7)), find(), alone=True)
case(RW, "kept in config.transactions", R(ins({"_id": 9}), 3), {"find": "transactions", "$db": "config", "filter": {"_id.id": Ref("s.id.id")}, "projection": {"_id": 0, "txnNum": 1}})

# ---- snapshot and causal reads
SN = "Snapshot reads"
AT = Ref("f.cursor.atClusterTime")
snap = lambda cmd, at=None: {**cmd, "readConcern": {"level": "snapshot", **({"atClusterTime": at} if at else {})}}
case(SN, "find, distinct and aggregate at one time", {"run": snap(find()), "as": "f"}, upd({}, INC, multi=True), dele({"_id": 2}), snap(find(), AT), snap({"distinct": "c", "key": "a"}, AT), snap({"aggregate": "c", "pipeline": [{"$group": {"_id": None, "s": {"$sum": "$a"}}}], "cursor": {}}, AT), find())
case(SN, "a cursor keeps its moment", {"run": snap(find(batchSize=2)), "as": "f"}, upd({}, INC, multi=True), {"getMore": Ref("f.cursor.id"), "collection": "c"})
case(SN, "through an index that changed since", {"run": snap(find({"a": {"$gte": 3}}, hint="a_1")), "as": "f"}, upd({}, INC, multi=True), snap(find({"a": {"$gte": 3}}, hint="a_1"), AT), snap(find({"a": {"$lt": 3}}, hint="a_1"), AT), setup={"c": {"docs": C, "indexes": [{"key": {"a": 1}, "name": "a_1"}]}})
case(SN, "commands without it", no(snap({"count": "c"})), no(snap(ins({"_id": 9}))), no(snap(fam({"_id": 1}, update=INC))), no(snap({"listCollections": 1})), fails="maybe")
case(SN, "times that can't be", no(snap(find(), Timestamp(1, 1))), no(snap(find(), Timestamp(0, 0))), no(snap(find(), Timestamp(4000000000, 1))), no({**find(), "readConcern": {"level": "local", "atClusterTime": Timestamp(1, 1)}}), no({**find(), "readConcern": {"level": "snapshot", "atClusterTime": 5}}))
case(SN, "atClusterTime and afterClusterTime together", {"run": snap(find()), "as": "f"}, no({**find(), "readConcern": {"level": "snapshot", "atClusterTime": AT, "afterClusterTime": AT}}))
case(SN, "a collection made later", {"run": snap(find()), "as": "f"}, {"create": "n"}, ins({"_id": 1}, c="n"), {"run": snap({"find": "n"}, AT), "fails": "maybe"}, fails="maybe")
case(SN, "a transaction at a given time", {"run": snap(find()), "as": "f"}, upd({}, INC, multi=True), B(snap(find(), AT)), commit(fails="maybe"), fails="maybe")
case(SN, "a write in a transaction at an old time conflicts", {"run": snap(find()), "as": "f"}, upd({"_id": 1}, INC), B(snap(find(), AT), fails="maybe"), T(upd({"_id": 1}, INC), fails="maybe"), commit(fails="maybe"), fails="maybe")

CC = "Sessions with causal consistency"
case(CC, "read after an operation", {"run": ins({"_id": 9}), "as": "w"}, {**find(), "readConcern": {"afterClusterTime": Ref("w.operationTime")}}, {**find(), "readConcern": {"level": "majority", "afterClusterTime": Ref("w.operationTime")}})
case(CC, "times that can't be", no({**find(), "readConcern": {"afterClusterTime": Timestamp(4000000000, 1)}}), no({**find(), "readConcern": {"afterClusterTime": 5}}), no({**find(), "readConcern": {"afterClusterTime": Timestamp(0, 0)}}), fails="maybe")
case(CC, "with levels that don't take it", {"run": ins({"_id": 9}), "as": "w"}, {**find(), "readConcern": {"level": "linearizable", "afterClusterTime": Ref("w.operationTime")}}, {**find(), "readConcern": {"level": "available", "afterClusterTime": Ref("w.operationTime")}}, fails="maybe")
case(CC, "a cluster time that nobody signed", {**find(), "$clusterTime": {"clusterTime": Timestamp(4000000000, 1), "signature": {"hash": Binary(b"\0" * 20), "keyId": Int64(0)}}}, fails="maybe")

WC = "Read and write concerns"
for i, wc in enumerate([{"w": 0}, {"w": 1}, {"w": 2, "wtimeout": 200}, {"w": "majority"}, {"w": "nowhere"}, {"w": -1}, {"w": 51}, {"w": 1.5}, {"w": 1, "j": True}, {"j": "x"}, {"wtimeout": -1}, {"w": 1, "nonsense": 1}, {"w": {"dc": 1}}, {}, {"fsync": True}, {"w": 0, "j": True}, {"w": None}]):
    case(WC, f"write concern {wc} on a set of one", {"run": {**ins({"_id": 9}), "writeConcern": wc}, "fails": "maybe"}, {"sleep": 0.1}, find(), fails="maybe")
    case(WC, f"write concern {wc} alone", {"run": {**ins({"_id": 9}), "writeConcern": wc}, "fails": "maybe"}, {"sleep": 0.1}, find(), on="single", fails="maybe")
for level in ("local", "available", "majority", "linearizable", "snapshot", "", "nonsense", 1):
    case(WC, f"read concern {level!r}", {**find(), "readConcern": {"level": level}}, {"aggregate": "c", "pipeline": [{"$match": {"_id": 1}}], "cursor": {}, "readConcern": {"level": level}}, {"distinct": "c", "key": "a", "readConcern": {"level": level}}, {"count": "c", "readConcern": {"level": level}}, {**ins({"_id": 9}), "readConcern": {"level": level}}, fails="maybe")
case(WC, "linearizable read of many", {**find({"a": {"$gte": 0}}), "readConcern": {"level": "linearizable"}}, {"aggregate": "c", "pipeline": [{"$out": "o"}], "cursor": {}, "readConcern": {"level": "linearizable"}}, fails="maybe")


# ---- sessions that interleave at random
def generate(seed):
    rnd = random.Random(seed)
    while True:
        yield interleaving(rnd)
        yield across(rnd)


def interleaving(R):
    """Three sessions and somebody without one, step by step: who conflicts with whom and who sees what must be exactly the same."""
    names, n, opened, steps, ids = "stv", dict.fromkeys("stv", 0), dict.fromkeys("stv", False), [], iter(range(100, 10**6))
    q = lambda: R.choice([{"_id": R.randrange(6)}, {"_id": R.randrange(6)}, {"a": R.randrange(6)}, {"a": {"$gte": R.randrange(6)}}, {"_id": {"$in": [R.randrange(6), R.randrange(6)]}}, {}])
    one = lambda: {"_id": R.randrange(6)}

    def read():
        return R.choice([lambda: find(q()), lambda: find(q(), hint=R.choice(["a_1", "_id_"])), lambda: {"aggregate": "c", "pipeline": [{"$match": q()}, {"$group": {"_id": None, "s": {"$sum": "$a"}, "n": {"$sum": 1}}}], "cursor": {}}, lambda: find(q(), limit=2, projection={"a": 1})])()

    def write():
        return R.choice([lambda: upd(one(), {"$inc": {"a": 1}}), lambda: upd(q(), {"$inc": {"a": R.choice([1, -1])}}, multi=True), lambda: upd(one(), {"$set": {"a": R.randrange(6)}}, upsert=True), lambda: dele(one(), 1), lambda: ins({"_id": R.choice([R.randrange(8), next(ids)]), "a": R.randrange(6)}),
                         lambda: fam(one(), update={"$inc": {"a": 1}}, new=R.random() < 0.5), lambda: fam(one(), remove=True), lambda: upd(one(), {"$set": {"u": R.randrange(4)}}), lambda: ins({"_id": next(ids), "a": 1}, {"_id": next(ids), "u": R.randrange(9)})])()
    for _ in range(R.randrange(6, 28)):
        s = R.choice(names)
        k = R.random()
        if k < 0.12:
            steps.append(read())
        elif k < 0.2 and not any(opened.values()):  # with one open it might have to wait
            steps.append(write())
        elif k < 0.24:
            steps.append({**write(), "maxTimeMS": 200})
        elif not opened[s] or k < 0.27:
            n[s] += 1
            opened[s] = True
            cmd = read() if R.random() < 0.6 else write()
            steps.append(B({**cmd, "readConcern": {"level": R.choice(["snapshot", "snapshot", "majority", "local"])}} if R.random() < 0.7 else cmd, n[s], s))
        elif k < 0.75:
            steps.append(T(read() if R.random() < 0.4 else write(), n[s], s))
        else:
            steps.append((commit if R.random() < 0.75 else abort)(n[s], s))
            opened[s] = R.random() < 0.05
    steps += [abort(n[s], s) for s in names if n[s]]
    start = [{"run": {"startSession": 1}, "as": s, "only": ["ok"]} for s in names]
    return {"area": LARGE, "feature": TX, "name": "random interleaving", "random": True, "on": "replset", "unordered": True, "setup": {"c": {"docs": [{"_id": i, "a": i} for i in range(5)], "indexes": [{"key": {"a": 1}, "name": "a_1"}, {"key": {"u": 1}, "name": "u_1", "unique": True, "sparse": True}]}}, "steps": [*start, *steps]}


UNIQUE = [{"key": {"u": 1}, "name": "u_1", "unique": True}]


def across(R):
    """Transactions over collections with unique values: taken, freed, moved and swapped, in each other's way and in their own."""
    names, n, opened, ids = "stv", dict.fromkeys("stv", 0), dict.fromkeys("stv", False), iter(range(100, 10**6))
    places = ["c", "d", "e", "e", "new"]  # c: one unique value; d: two fields together; e: unique among some and in an array; new: isn't there yet
    small = lambda: R.randrange(7)

    def doc(c, id_=None):
        d = {"_id": id_ if id_ is not None else R.choice([small(), next(ids)]), "u": small()}
        return {"c": d, "d": {**d, "k": R.randrange(2)}, "e": {**d, "on": R.random() < 0.6, "t": R.sample(range(12), R.randrange(1, 4))}, "new": d}[c]

    def query():
        return R.choice([lambda: {"_id": small()}, lambda: {"u": small()}, lambda: {"u": {"$gte": small()}}, lambda: {"_id": {"$in": [small(), small()]}}])()

    def change(c):
        kinds = [{"$set": {"u": small()}}, {"$inc": {"u": R.choice([1, -1, 20])}}, {"$unset": {"u": 1}}, {"$set": {"p": small()}}, [{"$set": {"u": {"$add": [{"$ifNull": ["$u", 0]}, 1]}}}]]
        return R.choice(kinds + {"d": [{"$set": {"k": R.randrange(2)}}, {"$set": {"k": R.randrange(2), "u": small()}}], "e": [{"$set": {"on": R.random() < 0.5}}, {"$push": {"t": R.randrange(12)}}, {"$pull": {"t": R.randrange(12)}}]}.get(c, []))

    def read():
        c = R.choice(places)
        hint = {"hint": {"c": "u_1", "d": "k_1_u_1", "e": "t_1"}[c]} if c != "new" and R.random() < 0.3 else {}
        both = {"aggregate": "c", "pipeline": [{"$lookup": {"from": "d", "localField": "u", "foreignField": "u", "as": "d", "pipeline": [{"$sort": {"_id": 1}}]}}, {"$sort": {"_id": 1}}], "cursor": {}}
        return R.choice([find(query(), find=c, **hint), find({}, find=c, **hint), {"distinct": c, "key": "u", "query": query()}, both])

    def write():
        c, one = R.choice(places), {R.choice(["_id", "u"]): small()}
        id_, v = small(), small()
        return R.choice([
            lambda: ins(doc(c), c=c), lambda: ins(doc(c), c=c), lambda: {**ins(*[doc(c) for _ in range(3)], c=c), "ordered": R.random() < 0.5},
            lambda: {**upd({"_id": small()}, change(c)), "update": c}, lambda: {**upd({"_id": small()}, change(c)), "update": c},
            lambda: {**upd({"_id": {"$lt": small()}}, change(c), multi=True), "update": c},
            lambda: {**upd({"u": v}, {"$set": {"p": small()}}, upsert=True), "update": c},
            lambda: {**upd({"_id": id_}, doc(c, id_), upsert=R.random() < 0.5), "update": c},
            lambda: {**dele(one, 1), "delete": c}, lambda: {**dele({"_id": small()}, 0), "delete": c},
            lambda: fam({"_id": small()}, findAndModify=c, update=change(c), new=R.random() < 0.5), lambda: fam({"_id": small()}, findAndModify=c, remove=True),
            # two documents exchange their unique values by way of a third one
            lambda: {"update": c, "updates": [{"q": {"_id": 0}, "u": {"$set": {"u": 90}}}, {"q": {"_id": 1}, "u": {"$set": {"u": 0}}}, {"q": {"_id": 0}, "u": {"$set": {"u": 1}}}]},
        ])()
    steps = []
    for _ in range(R.randrange(8, 32)):
        s, k = R.choice(names), R.random()
        if k < 0.1:
            steps.append(read())
        elif k < 0.2:
            steps.append({**write(), "maxTimeMS": 200} if any(opened.values()) else write())  # with one open it might have to wait
        elif not opened[s]:
            n[s] += 1
            opened[s] = True
            cmd = read() if R.random() < 0.4 else write()
            steps.append(B({**cmd, "readConcern": {"level": R.choice(["snapshot", "snapshot", "majority", "local"])}} if R.random() < 0.7 else cmd, n[s], s))
        elif k < 0.8:
            steps.append(T(read() if R.random() < 0.35 else write(), n[s], s))
        else:
            steps.append((commit if R.random() < 0.8 else abort)(n[s], s))
            opened[s] = False
    steps += [commit(n[s], s) for s in names if opened[s]]
    setup = {"c": {"docs": [{"_id": i, "u": i} for i in range(5)], "indexes": UNIQUE},
             "d": {"docs": [{"_id": i, "k": i % 2, "u": i // 2} for i in range(5)], "indexes": [{"key": {"k": 1, "u": 1}, "name": "k_1_u_1", "unique": True}]},
             "e": {"docs": [{"_id": i, "u": i, "on": i < 3, "t": [i, i + 6]} for i in range(5)], "indexes": [{"key": {"u": 1}, "name": "u_1", "unique": True, "partialFilterExpression": {"on": True}}, {"key": {"t": 1}, "name": "t_1", "unique": True}]}}
    start = [{"run": {"startSession": 1}, "as": s, "only": ["ok"]} for s in names]
    return {"area": LARGE, "feature": TX, "name": "random transactions over collections with unique values", "random": True, "on": "replset", "unordered": True, "setup": setup, "steps": [*start, *steps]}
