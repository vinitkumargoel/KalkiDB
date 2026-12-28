"""Writing, indexes, views and time series: what differed when MongoDB's own tests were run against both servers."""
import datetime
import uuid
from bson import Binary, Int64, SON, Timestamp
from bson.code import Code
from bson.decimal128 import Decimal128
from cases._make import maker, no
from lib import Ref

LISTS = []


def area(name, **always):
    cases, case, table = maker(name, **always)
    LISTS.append(cases)
    return case, table


write, writes = area("Reading and writing")
change, changes = area("Update operators")
other, others = area("Other commands")
kind, kinds = area("Collection types, validation and collation")
index, indexes = area("Index types and options")
stage, stages = area("Aggregation stages")
SEE = {"find": "c", "sort": {"_id": 1}}
DAY = datetime.datetime(2024, 5, 1)


def upd(u, q=None, coll="c", **more):
    top = {k: more.pop(k) for k in ("let", "bypassEmptyTsReplacement", "bypassDocumentValidation", "stmtIds", "ordered") if k in more}
    return {"update": coll, "updates": [{"q": {} if q is None else q, "u": u, **more}], **top}


def agg(*pipeline, on="c", **more):
    return {"aggregate": on, "pipeline": list(pipeline), "cursor": {}, **more}


def bulk(*ops, on="c", **more):
    return {"bulkWrite": 1, "ops": list(ops), "nsInfo": [{"ns": f"@db.{on}"}], **more, "$db": "admin"}


def mk(key, c="c", **more):
    return {"createIndexes": c, "indexes": [{"key": key, "name": "i", **more}]}


# ---------------------------------------------------------------- paths of updates

ONE = {"c": [{"_id": 1, "a": 1, "l": [1, 2, 3], "o": {"x": [{"y": 1}, {"y": 2}]}}]}
for op, v in {"$set": 1, "$inc": 1, "$unset": 1, "$push": 1, "$rename": "b", "$min": 1, "$addToSet": 1, "$mul": 2}.items():
    changes(op, {f"a path with {n} dots": upd({op: {"z." * n + "a": v}}) for n in (99, 178, 199, 200, 254, 255, 256, 300)}, setup=ONE, fails="maybe")
changes("$set", {f"a path of {t}": upd({"$set": {p: 1}}) for t, p in {"nothing but dots": "." * 100, "one dot": ".", "nothing": "", "a dot in front": ".a", "a dot behind": "a.", "two dots": "a..b", "a dollar": "$a", "a dollar within": "o.$a",
                                                                        "a dollar inside a name": "o.a$b", "1000 characters": "x" * 1000, "numbers": "l.7", "a leading zero": "l.01", "a number in a document": "o.0"}.items()}, setup=ONE, fails="maybe")
changes("$ (positional)", {
    "without a list in the filter": upd({"$set": {"l.$": 5}}, {"_id": 1}), "in the middle": upd({"$set": {"o.x.$.z": 5}}, {"o.x.y": 2}), "with an upsert": upd({"$set": {"l.$": 5}}, {"_id": 9}, upsert=True),
    "the same element twice": upd({"$set": {"o.x.$.y": 5, "o.x.1.y": 6}}, {"o.x.y": 2}), "one element, two fields": upd({"$set": {"o.x.$.y": 5, "o.x.1.z": 6}}, {"o.x.y": 2}), "the element and a field in it": upd({"$set": {"o.x.$": 5, "o.x.1.z": 6}}, {"o.x.y": 2}),
    "twice in a path": upd({"$set": {"o.$.x.$": 5}}, {"o.x.y": 2}), "first": upd({"$set": {"$.a": 5}}, {"o.x.y": 2}),
}, setup=ONE, fails="maybe")
changes("$[name] (filtered)", {f"arrayFilters: {t}": upd({"$set": {"l.$[i]": 5}}, arrayFilters=f) for t, f in {
    "a string": "bad", "one too many": [{"i": 1}, {"j": 1}], "the same name twice": [{"i": 1}, {"i": 2}], "an empty one": [{}], "two names in one": [{"i.a": 1, "j.a": 1}], "$or": [{"$or": [{"i": 1}, {"i": 3}]}], "another name": [{"j": 1}],
    "none": [], "a capital": [{"I": 1}], "$expr": [{"$expr": {"$eq": ["$i", 1]}}], "a number": [1], "null": None, "$text": [{"$text": {"$search": "x"}}], "a range": [{"i": {"$gte": 2}}], "a bad operator": [{"i": {"$foo": 2}}]}.items()}, setup=ONE, fails="maybe")
changes("$[name] (filtered)", {f"the name {n!r}": upd({"$set": {f"l.$[{n}]": 5}}, arrayFilters=[{n: 1}]) for n in ("I", "1", "a b", "", "a.b", "aB2", "é")}, setup=ONE, fails="maybe")
change("$[name] (filtered)", "missing altogether", no(upd({"$set": {"l.$[i]": 5}})), setup=ONE)
change("$[name] (filtered)", "with a pipeline", no(upd([{"$set": {"a": 1}}], arrayFilters=[{"i": 1}])), setup=ONE)

# ---------------------------------------------------------------- constants, upserts with a document that is supplied

for title, step in {
        "in a pipeline": upd([{"$set": {"k": "$$n"}}], c={"n": 7}), "in the filter": upd({"$set": {"k": 1}}, {"$expr": {"$eq": ["$a", "$$n"]}}, c={"n": 1}), "in both": upd([{"$set": {"k": "$$n"}}], {"$expr": {"$eq": ["$a", "$$n"]}}, c={"n": 1}),
        "over let": upd([{"$set": {"k": "$$n"}}], {"$expr": {"$eq": ["$a", "$$n"]}}, c={"n": 1}, let={"n": 7}), "with operators": upd({"$set": {"k": 1}}, c={"n": 1}), "empty, with operators": upd({"$set": {"k": 1}}, c={}),
        "and a filter that is wrong": upd({"$set": {"k": 1}}, {"$bad": 1}, c={"n": 1}), "a number": upd([{"$set": {"k": 1}}], c=5), "an expression": upd([{"$set": {"k": "$$n"}}], c={"n": {"$add": [1, 2]}}),
        "a capital name": upd([{"$set": {"k": "$$N"}}], c={"N": 1}), "a field path": upd([{"$set": {"k": "$$n"}}], c={"n": "$a"})}.items():
    change("Update with a pipeline", f"constants {title}", step, SEE, setup=ONE, fails="maybe")
for title, step in {
        "found": upd([{"$set": {"b": 1}}], {"_id": 1}, upsert=True, upsertSupplied=True, c={"new": {"_id": 1, "z": 1}}), "not found": upd([{"$set": {"b": 1}}], {"_id": 9}, upsert=True, upsertSupplied=True, c={"new": {"_id": 9, "z": 1}}),
        "without upsert": upd([{"$set": {"b": 1}}], {"_id": 9}, upsertSupplied=True, c={"new": {"_id": 9}}), "without the document": upd([{"$set": {"b": 1}}], {"_id": 9}, upsert=True, upsertSupplied=True), "no document": upd([{"$set": {"b": 1}}], {"_id": 9}, upsert=True, upsertSupplied=True, c={"new": 5}),
        "another _id": upd([{"$set": {"b": 1}}], {"_id": 9}, upsert=True, upsertSupplied=True, c={"new": {"_id": 8}}), "with operators": upd({"$set": {"b": 1}}, {"_id": 9}, upsert=True, upsertSupplied=True), "an _id that is a list": upd([{"$set": {"b": 1}}], {"a": 88}, upsert=True, upsertSupplied=True, c={"new": {"_id": [1]}})}.items():
    write("update", f"upsertSupplied, {title}", step, SEE, setup=ONE, fails="maybe")

# ---------------------------------------------------------------- the empty timestamp

T0 = Timestamp(0, 0)
OLD = {"c": [{"_id": i} for i in range(1, 6)]}

TOLD = agg({"$sort": {"_id": 1}}, {"$project": {"a": {"$eq": ["$a", T0]}, "deep": {"$eq": ["$b.t", T0]}, "id": {"$eq": ["$_id", T0]}}}, )
for by in (None, True, False):
    o = {} if by is None else {"bypassEmptyTsReplacement": by}
    t = "" if by is None else f", bypassEmptyTsReplacement {by}"
    write("insert", f"an empty timestamp{t}", {"insert": "c", "documents": [{"_id": 9, "a": T0, "b": {"t": T0}}], **o}, TOLD, setup=OLD, state=False)
    write("update", f"an empty timestamp{t}", *(upd(u, {"_id": i}, **o) for i, u in enumerate(({"$set": {"a": T0}}, {"a": T0, "b": {"t": T0}}, [{"$set": {"a": T0}}], [{"$replaceWith": {"_id": 4, "a": T0, "b": {"t": T0}}}]), 1)),
          upd({"a": T0}, {"_id": 20}, upsert=True, **o), upd({"$set": {"a": T0}}, {"_id": 21}, upsert=True, **o), TOLD, setup=OLD, state=False)
    write("findAndModify", f"an empty timestamp{t}", *({"findAndModify": "c", "query": {"_id": i}, "update": u, **o} for i, u in enumerate(({"$set": {"a": T0}}, {"a": T0}, [{"$set": {"a": T0}}]), 1)), TOLD, setup=OLD, state=False)
    write("bulkWrite", f"an empty timestamp{t}", bulk({"insert": 0, "document": {"_id": 9, "a": T0}}, {"update": 0, "filter": {"_id": 1}, "updateMods": {"$set": {"a": T0}}}, {"update": 0, "filter": {"_id": 2}, "updateMods": {"a": T0}},
          {"update": 0, "filter": {"_id": 30}, "updateMods": {"a": T0}, "upsert": True}, **o), TOLD, setup=OLD, state=False)

# ---------------------------------------------------------------- what counts as a change; a validator that the old document breaks

same = {"an empty replacement": {}, "the same fields": {"b": 1}, "with the _id": {"_id": 1, "b": 1}, "the fields in another order": {"b": 1, "_id": 1}, "$set": {"$set": {"b": 1}}, "$unset of nothing": {"$unset": {"z": 1}}, "a pipeline": [{"$set": {"b": 1}}],
        "a pipeline that replaces": [{"$replaceWith": {"_id": 1, "b": 1}}], "a pipeline without the _id": [{"$replaceWith": {"b": 1}}], "a double for an int": {"$set": {"b": 1.0}}}
for level in ("strict", "moderate"):
    held = {"c": {"options": {}, "docs": [{"_id": 1, "b": 1}, {"_id": 2, "a": 1, "b": 1}]}}
    rule = {"collMod": "c", "validator": {"$jsonSchema": {"required": ["a"]}}, "validationLevel": level}
    for i in (1, 2):
        kinds("validationLevel", {f"{level}, {'a document that breaks the rule' if i == 1 else 'one that keeps it'}, {n}": upd(u, {"_id": i}) for n, u in same.items() if i == 1 or "_id" not in str(u)}, before=[rule], setup=held, fails="maybe")
writes("findAndModify", {f"no change: {n}": {"findAndModify": "c", "query": {"_id": 1}, "update": u, "new": True} for n, u in same.items()}, setup={"c": [{"_id": 1, "b": 1}]})
for v in ({"a": "xyz"}, {"$jsonSchema": {"properties": {"a": {"enum": ["xyz"]}}}}, {"$expr": {"$eq": ["$a", "xyz"]}}):
    kind("Default collation of a collection", f"a validator with {next(iter(v))}", *({"insert": "c", "documents": [{"_id": x, "a": x}]} for x in ("xyz", "XYZ", "q")), {"find": "c", "filter": v}, setup={"c": {"options": {"validator": v, "collation": {"locale": "en", "strength": 2}}}}, fails="maybe", unordered=True)
for action in ("warn", "error"):
    kind("validationAction", f"a validator that fails itself, {action}", {"collMod": "c", "validator": {"$expr": {"$divide": [10, "$x"]}}, "validationAction": action}, {"insert": "c", "documents": [{"_id": 5, "x": 0}]}, {"insert": "c", "documents": [{"_id": 6, "x": 2}]}, setup=ONE, fails="maybe")
kinds("Validator with $jsonSchema", {f"encryption keywords, {t}": {"create": "e", "validator": {"$jsonSchema": s}, **o} for s, w in (({"properties": {"a": {"encrypt": {"bsonType": "string"}}}}, "encrypt"), ({"encryptMetadata": {"keyId": []}}, "encryptMetadata"))
      for t, o in {f"{w}, warn": {"validationAction": "warn"}, f"{w}, moderate": {"validationLevel": "moderate"}, f"{w}, off": {"validationLevel": "off"}, f"{w}, as usual": {}}.items()}, fails="maybe", state=False)

# ---------------------------------------------------------------- options of writing commands

writes("findAndModify", {t: {"findAndModify": "c", "query": {"_id": 1}, **o} for t, o in {
    "neither update nor remove": {}, "both": {"update": {"a": 1}, "remove": True}, "remove and new": {"remove": True, "new": True}, "remove and upsert": {"remove": True, "upsert": True}, "remove and arrayFilters": {"remove": True, "arrayFilters": []},
    "a replacement and arrayFilters": {"update": {"a": 1}, "arrayFilters": [{"i": 1}]}, "remove is false": {"remove": False}, "a number as update": {"update": 3}, "a stage that is not allowed": {"update": [{"$group": {"_id": 1}}]}, "an unknown operator": {"update": {"$foo": 1}},
    "a sort that is a number": {"update": {"a": 1}, "sort": 5}, "an unknown option": {"update": {"a": 1}, "foo": 1}, "a hint that names no index": {"update": {"a": 1}, "hint": "zz"}}.items()}, setup=ONE, fails="maybe")
for n, cmd in {"insert": {"insert": "c", "documents": [{"_id": 7}, {"_id": 8}]}, "update": {"update": "c", "updates": [{"q": {"_id": 1}, "u": {"$set": {"b": 1}}}, {"q": {"_id": 1}, "u": {"$set": {"b": 2}}}]}, "delete": {"delete": "c", "deletes": [{"q": {"_id": 1}, "limit": 1}, {"q": {"_id": 2}, "limit": 1}]}}.items():
    writes(n, {f"stmtIds {s}": {**cmd, "stmtIds": s} for s in ([1, 1], [1, 2], [-1, -1], [0, -1], [1], [1, 2, 3], [])}, setup=ONE, fails="maybe")
    write(n, "a hint that names no index", no({"update": "c", "updates": [{"q": {}, "u": {"$set": {"a": 1}}, "hint": "zz"}]} if n == "update" else {"delete": "c", "deletes": [{"q": {}, "limit": 1, "hint": "zz"}]} if n == "delete" else {**cmd, "hint": "zz"}), setup=ONE)
write("update", "sort with many", no(upd({"$set": {"b": 1}}, multi=True, sort={"a": 1})), setup=ONE)
names = {"nothing": "", "a dot behind": "a.", "a dot in front": ".a", "two dots": "a..b", "a dollar in front": "$a", "a dollar": "a$b", "system.foo": "system.foo", "300 letters": "x" * 300, "a number": 3, "null": None, "a document": {"a": 1}, "a list": ["x"]}
for title, f in {"find": lambda n: {"find": n}, "insert": lambda n: {"insert": n, "documents": [{"_id": 1}]}, "update": lambda n: {"update": n, "updates": [{"q": {}, "u": {"$set": {"a": 1}}}]}, "delete": lambda n: {"delete": n, "deletes": [{"q": {}, "limit": 0}]},
                 "count": lambda n: {"count": n}, "distinct": lambda n: {"distinct": n, "key": "a"}, "aggregate": lambda n: {"aggregate": n, "pipeline": [], "cursor": {}}}.items():
    write(title, "names that a collection can't have", *(f(n) for n in names.values()), fails="maybe", state=False)
for title, f in {"$out": lambda n: agg({"$out": n}), "$merge": lambda n: agg({"$merge": {"into": n}}), "$lookup": lambda n: agg({"$lookup": {"from": n, "pipeline": [], "as": "x"}}), "$unionWith": lambda n: agg({"$unionWith": n})}.items():
    stage(title, "names that a collection can't have", *(f(n) for n in names.values() if n != "a$b"), setup=ONE, fails="maybe", state=False)
other("create", "names that a collection can't have", *({"create": n} for n in names.values()), fails="maybe", state=False)
other("createIndexes", "names that a collection can't have", *({"createIndexes": n, "indexes": [{"key": {"a": 1}, "name": "a"}]} for n in names.values()), fails="maybe", state=False)
other("renameCollection", "names that a collection can't have", *({"renameCollection": "@db.c", "to": n, "$db": "admin"} for n in ("", "@db", "@db.", ".a", "a b.c", "@db.$x", "a/b.c", "$a.b", "x" * 70 + ".a")), setup=ONE, fails="maybe")

# ---------------------------------------------------------------- bulkWrite

ins = {"insert": 0, "document": {"_id": 10}}
U = {"update": 0, "filter": {"_id": 1}, "updateMods": {"$set": {"z": 1}}}
for title, cmd in {
        "no ops": bulk(), "a namespace that isn't there": bulk({"insert": 1, "document": {"_id": 1}}), "one fails, in order": bulk(ins, ins, {"insert": 0, "document": {"_id": 12}}), "one fails, in any order": bulk(ins, ins, {"insert": 0, "document": {"_id": 12}}, ordered=False),
        "errorsOnly": bulk(ins, ins, U, ordered=False, errorsOnly=True), "constants": bulk({**U, "updateMods": [{"$set": {"q": "$$k"}}], "constants": {"k": 5}}), "constants in the filter": bulk({**U, "filter": {"$expr": {"$eq": ["$_id", "$$k"]}}, "constants": {"k": 1}}),
        "constants with operators": bulk({**U, "constants": {"k": 5}}), "constants that are a number": bulk({**U, "updateMods": [{"$set": {"q": 1}}], "constants": 5}), "an operation of no kind": bulk({"foo": 0}), "an empty operation": bulk({}), "an operation that is a number": bulk(1),
        "an insert without a document": bulk({"insert": 0}), "a document that is a number": bulk({"insert": 0, "document": 1}), "a number that is a string": bulk({"insert": "a", "document": {}}), "a negative number": bulk({"insert": -1, "document": {}}), "a delete without a filter": bulk({"delete": 0}),
        "return": bulk({"delete": 0, "filter": {}, "return": True}), "arrayFilters": bulk({**U, "updateMods": {"$set": {"l.$[i]": 9}}, "arrayFilters": [{"i": 2}]}), "arrayFilters that fit nothing": bulk({**U, "arrayFilters": [{"i": 2}]}), "a hint that names no index": bulk({**U, "hint": "zz"}),
        "an unknown option": bulk(ins, foo=1), "let": bulk({**U, "updateMods": [{"$set": {"q": "$$k"}}]}, let={"k": 3}), "comment": bulk(U, comment={"a": 1}), "an upsert": bulk({**U, "filter": {"_id": 77}, "upsert": True}), "upsertSupplied": bulk({**U, "filter": {"_id": 78}, "upsert": True, "upsertSupplied": True, "updateMods": [{"$set": {"q": 1}}], "constants": {"new": {"_id": 78, "k": 1}}}),
        "a small batch": bulk(ins, U, cursor={"batchSize": 1}), "sort": bulk({**U, "sort": {"a": -1}}), "sort with many": bulk({**U, "sort": {"a": -1}, "multi": True})}.items():
    write("bulkWrite", f"checks: {title}", cmd, SEE, setup=ONE, fails="maybe")
write("bulkWrite", "not in the admin database", no({**bulk(ins), "$db": "@db"}), setup=ONE)

# ---------------------------------------------------------------- $merge

SRC = {"c": [{"_id": 1, "a": 1, "b": 1}, {"_id": 2, "a": 2}], "u": [{"_id": 1, "q": 1}]}
for m in ("replace", "keepExisting", "merge", "fail", [{"$set": {"z": 1}}], []):
    stages("$merge", {f"whenMatched {m if isinstance(m, str) else 'a pipeline of ' + str(len(m))}, whenNotMatched {w}": [agg({"$merge": {"into": "u", "whenMatched": m, "whenNotMatched": w}}), {**SEE, "find": "u"}] for w in ("insert", "discard", "fail")}, setup=SRC, fails="maybe")
stages("$merge", {t: agg({"$merge": o}) for t, o in {
    "an unknown whenMatched": {"into": "u", "whenMatched": "x"}, "an unknown whenNotMatched": {"into": "u", "whenNotMatched": "x"}, "let without a pipeline": {"into": "u", "let": {"x": 1}}, "let with a pipeline": {"into": "u", "let": {"x": "$a"}, "whenMatched": [{"$set": {"v": "$$x"}}]},
    "into itself": {"into": "c"}, "nothing": {}, "a number": 1, "on nothing": {"into": "u", "on": []}, "on the same twice": {"into": "u", "on": ["_id", "_id"]}, "on a number": {"into": "u", "on": 1}, "on a field without an index": {"into": "u", "on": "a"}, "an unknown option": {"into": "u", "foo": 1},
    "the admin database": {"into": {"db": "admin", "coll": "x"}}, "the config database": {"into": {"db": "config", "coll": "x"}}, "a stage that is not allowed": {"into": "u", "whenMatched": [{"$group": {"_id": 1}}]}}.items()}, setup=SRC, fails="maybe")
UNIQUE = {"plain": ({"a": 1}, {"unique": True}, "a"), "sparse": ({"a": 1}, {"unique": True, "sparse": True}, "a"), "partial": ({"a": 1}, {"unique": True, "partialFilterExpression": {"a": 1}}, "a"), "not unique": ({"a": 1}, {}, "a"), "of another language": ({"a": 1}, {"unique": True, "collation": {"locale": "en"}}, "a"),
          "of two fields": (SON([("a", -1), ("_id", 1)]), {"unique": True}, ["_id", "a"]), "2dsphere": (SON([("a", 1), ("g", "2dsphere")]), {"unique": True}, ["a", "g"]), "text": (SON([("a", 1), ("t", "text")]), {"unique": True}, ["a"]), "2d": ({"a": "2d"}, {"unique": True}, ["a"]), "hashed": ({"a": "hashed"}, {}, "a")}
for t, (key, o, on) in UNIQUE.items():
    stage("$merge", f"an index: {t}", mk(key, "t", **o), agg({"$merge": {"into": "t", "on": on}}), agg({"$merge": {"into": "t", "on": on}}, collation={"locale": "en"}), agg({"$project": {"b": 1}}, {"$merge": {"into": "t", "on": on}}), agg({"$project": {"a": [1]}}, {"$merge": {"into": "t", "on": on}}), {**SEE, "find": "t"}, setup={**SRC, "t": []}, fails="maybe")

# ---------------------------------------------------------------- checks of indexes

indexes("Text", {f"a second one, {t}": mk(k, name=n, **o) for t, (k, n, o) in {
    "of another field": ({"z": "text"}, "j", {}), "the same": ({"a": "text", "b": "text"}, "i", {"weights": {"a": 10}}), "the fields in another order": (SON([("b", "text"), ("a", "text")]), "i", {"weights": {"a": 10, "b": 1}}), "other weights": ({"a": "text", "b": "text"}, "i", {"weights": {"a": 5}}), "another name": ({"a": "text", "b": "text"}, "j", {"weights": {"a": 10}})}.items()},
    before=lambda steps: [], setup={"c": {"docs": [{"_id": 1, "a": "x"}], "indexes": [{"key": {"a": "text", "b": "text"}, "name": "i", "weights": {"a": 10}}]}}, fails="maybe")
index("Text", "two in one command", no({"createIndexes": "c", "indexes": [{"key": {"q": "text"}, "name": "x"}, {"key": {"r": "text"}, "name": "y"}]}), {"listIndexes": "c"}, setup=ONE, fails=True)
for t, (key, o) in {
        "_fts": ({"_fts": 1}, {}), "_ftsx": ({"_ftsx": 1}, {}), "_fts without weights": (SON([("_fts", "text"), ("_ftsx", 1)]), {}), "_fts with weights": (SON([("_fts", "text"), ("_ftsx", 1)]), {"weights": {"a": 1}}), "weights $**": ({"d": "text"}, {"weights": "$**"}), "weights with a name": ({"a": "text"}, {"weights": "zz"}),
        "a dollar in the path": ({"a.$custom": "text"}, {}), "$** in the path": ({"a.$**": "text"}, {}), "a dollar in the weights": ({"a": "text"}, {"weights": {"a.$b": 1}}), "no weight": ({"a": "text"}, {"weights": {"a": 0}}), "a negative weight": ({"a": "text"}, {"weights": {"a": -1}}), "a huge weight": ({"a": "text"}, {"weights": {"a": 100000}}),
        "an unknown language": ({"a": "text"}, {"default_language": "xx"}), "a language that is a number": ({"a": "text"}, {"default_language": 5}), "an override that is a number": ({"a": "text"}, {"language_override": 5}), "an override with a dollar": ({"a": "text"}, {"language_override": "$a"}), "an empty override": ({"a": "text"}, {"language_override": ""}),
        "an override with a dot": ({"a": "text"}, {"language_override": "a.b"}), "version 1": ({"a": "text"}, {"textIndexVersion": 1}), "version 2": ({"a": "text"}, {"textIndexVersion": 2}), "version 4": ({"a": "text"}, {"textIndexVersion": 4}), "version x": ({"a": "text"}, {"textIndexVersion": "x"}), "text apart": (SON([("a", "text"), ("b", 1), ("c", "text")]), {}),
        "between two fields": (SON([("x", 1), ("a", "text"), ("y", -1)]), {}), "after 2d": (SON([("x", "2d"), ("a", "text")]), {}), "unique": ({"a": "text"}, {"unique": True}), "of another language": ({"a": "text"}, {"collation": {"locale": "fr"}})}.items():
    index("Text", f"checks: {t}", mk(key, **o), {"listIndexes": "c"}, setup=ONE, fails="maybe")
for t, o in {"min above max": {"min": 5, "max": 1}, "an endless min": {"min": float("-inf"), "max": 1}, "a huge range": {"min": -1e300, "max": 1e300}, "min is max": {"min": 1, "max": 1}, "no number": {"min": float("nan"), "max": 1}, "0 bits": {"bits": 0}, "33 bits": {"bits": 33}, "bits as text": {"bits": "a"}, "1 bit": {"bits": 1}, "32 bits": {"bits": 32}}.items():
    index("2d", f"checks: {t}", mk({"a": "2d"}, **o), {"listIndexes": "c"}, setup=ONE, fails="maybe")
index("2d", "checks: two of them", mk({"p": "2d", "q": "2d"}), setup=ONE, fails=True)
index("2d", "checks: not the first field", mk(SON([("b", 1), ("p", "2d")])), setup=ONE, fails=True)
for t, o in {f"version {v}": {"2dsphereIndexVersion": v} for v in (0, 1, 2, 3, 4, 9, "a")}.items():
    index("2dsphere", f"checks: {t}", mk({"p": "2dsphere"}, **o), {"listIndexes": "c"}, setup=ONE, fails="maybe")
for t, o in {"levels upside down": {"coarsestIndexedLevel": 5, "finestIndexedLevel": 3}, "too fine": {"finestIndexedLevel": 31}, "below 0": {"coarsestIndexedLevel": -1}, "levels": {"coarsestIndexedLevel": 3, "finestIndexedLevel": 20}}.items():
    index("2dsphere", f"checks: {t}", mk({"p": "2dsphere"}, **o), {"listIndexes": "c"}, setup=ONE, fails="maybe")
for t, (key, o) in {"unique and prepareUnique": ({"a": 1}, {"unique": True, "prepareUnique": True}), "sparse as a number": ({"a": 1}, {"sparse": 12345}), "sparse as 0": ({"a": 1}, {"sparse": 0}), "unique as a number": ({"a": 1}, {"unique": 12345}), "hidden as a number": ({"a": 1}, {"hidden": 1}), "direction 0": ({"a": 0}, {}), "no number": ({"a": float("nan")}, {}),
                    "a direction as text": ({"a": "up"}, {}), "a direction that is true": ({"a": True}, {}), "clustered": ({"a": 1}, {"clustered": True}), "clustered _id": ({"_id": 1}, {"clustered": True, "unique": True}), "an unknown option": ({"a": 1}, {"foo": 1}), "an empty key": ({}, {}), "an empty name in the key": ({"": 1}, {}), "a dollar name": ({"$a": 1}, {}), "the name _id_": ({"a": 1}, {"name": "_id_"}),
                    "the name *": ({"a": 1}, {"name": "*"}), "no name": ({"a": 1}, {"name": ""}), "expires in the past": ({"a": 1}, {"expireAfterSeconds": -1}), "expires as text": ({"a": 1}, {"expireAfterSeconds": "x"}), "expires, two fields": ({"a": 1, "b": 1}, {"expireAfterSeconds": 5}), "expires never": ({"a": 1}, {"expireAfterSeconds": float("nan")}),
                    "a storage engine that isn't known": ({"a": 1}, {"storageEngine": {"foo": {}}}), "settings of the storage engine": ({"a": 1}, {"storageEngine": {"wiredTiger": {"configString": "block_compressor=zlib"}}}), "bad settings of the storage engine": ({"a": 1}, {"storageEngine": {"wiredTiger": {"configString": "foo=bar"}}}), "an empty storage engine": ({"a": 1}, {"storageEngine": {}})}.items():
    index("Single field", f"checks: {t}", mk(key, **o), {"listIndexes": "c"}, setup=ONE, fails="maybe")
for t, (key, o) in {"_id with a name": ({"_id": 1}, {"name": "x"}), "_id as a long": ({"_id": Int64(1)}, {}), "_id as 1.5": ({"_id": 1.5}, {}), "_id backwards": ({"_id": -1}, {}), "_id as 2": ({"_id": 2}, {}), "_id hashed": ({"_id": "hashed"}, {}), "_id unique": ({"_id": 1}, {"unique": True}), "_id sparse": ({"_id": 1}, {"sparse": True}), "_id that expires": ({"_id": 1}, {"expireAfterSeconds": 5}), "_id true": ({"_id": True}, {})}.items():
    index("Single field", f"checks: {t}", mk(key, **o), {"listIndexes": "c"}, setup=ONE, fails="maybe")


def nest(n, last):
    return last if n == 0 else {"$and": [nest(n - 1, last)]}


indexes("Partial", {**{f"$and {n} deep": mk({"x": 1}, partialFilterExpression=nest(n, {"x": 3})) for n in range(1, 7)}, **{f"with {t}": mk({"x": 1}, partialFilterExpression=f) for t, f in {
    "$or": {"$or": [{"x": 3}, {"y": 3}]}, "$or in $or": {"$or": [{"x": 1}, {"$or": [{"x": 3}, {"y": 1}]}]}, "$in": {"x": {"$in": [1, 2]}}, "$ne": {"x": {"$ne": 1}}, "$exists false": {"x": {"$exists": False}}, "$exists true": {"x": {"$exists": True}}, "$type": {"x": {"$type": "int"}}, "$expr": {"$expr": {"$eq": ["$x", 1]}}, "$not": {"x": {"$not": {"$gt": 1}}},
    "$regex": {"x": {"$regex": "a"}}, "nothing": {}, "a number": 5, "$geoWithin": {"p": {"$geoWithin": {"$box": [[0, 0], [1, 1]]}}}}.items()}}, after=[{"listIndexes": "c"}], setup=ONE, fails="maybe")
LIKE = {"collation": {"locale": "en", "strength": 1}, "partialFilterExpression": {"a": {"$gt": 0, "$lt": 10}, "b": "x"}}
indexes("Partial", {f"made again {t}": mk({"a": 1}, **{**LIKE, **o}) for t, o in {"the same": {}, "with another name": {"name": "j"}, "the filter written another way": {"partialFilterExpression": {"b": "x", "a": {"$lt": 10, "$gt": 0}}}, "with another filter": {"name": "k", "partialFilterExpression": {"a": {"$gt": 1}}},
        "unique": {"name": "k", "unique": True}, "sparse": {"name": "k", "sparse": True}, "with another strength": {"name": "k", "collation": {"locale": "en", "strength": 2}}, "with the same name, unique": {"unique": True}}.items()}, before=lambda s: [mk({"a": 1}, **LIKE)], after=[{"listIndexes": "c"}], setup=ONE, fails="maybe")
TWICE = {"c": {"docs": [{"_id": 1, "a": "a"}, {"_id": 2, "a": "A"}, {"_id": 3, "a": 20}], "indexes": [{"key": {"a": 1}, "name": "s"}, {"key": {"a": 1}, "name": "ci", "collation": {"locale": "en", "strength": 2}}]}}
BOTH = {"find": {"find": "c", "filter": {"a": 20}, "hint": {"a": 1}}, "aggregate": agg({"$match": {"a": 20}}, hint={"a": 1}), "count": {"count": "c", "query": {"a": 20}, "hint": {"a": 1}}, "distinct": {"distinct": "c", "key": "a", "hint": {"a": 1}}, "delete": {"delete": "c", "deletes": [{"q": {"a": 20}, "limit": 1, "hint": {"a": 1}}]},
        "update": upd({"$set": {"b": 1}}, {"a": 20}, hint={"a": 1}), "findAndModify": {"findAndModify": "c", "query": {"a": 20}, "remove": True, "hint": {"a": 1}}}
for n, cmd in BOTH.items():
    write(n, "a hint that two indexes answer to", cmd, setup=TWICE, fails="maybe")
for t, o in {"by its name": {"hint": "ci"}, "by its name, with its collation": {"hint": "ci", "collation": {"locale": "en", "strength": 2}}, "by the other name, with a collation": {"hint": "s", "collation": {"locale": "en", "strength": 2}}}.items():
    index("Collation", f"a hint {t}", {"find": "c", "filter": {"a": "a"}, **o}, setup=TWICE, unordered=True)
index("Collation", "indexes of version 1 don't inherit the collation", mk({"a": 1}, v=1), mk({"b": 1}, name="j", v=2), no(mk({"e": 1}, name="k", v=1, collation={"locale": "en"})), {"listIndexes": "c"}, setup={"c": {"options": {"collation": {"locale": "fr"}}}})
for t, more in {"text": ({"e": "text"}, {}), "hashed": ({"e": "hashed"}, {}), "2dsphere": ({"e": "2dsphere"}, {}), "wildcard": ({"$**": 1}, {}), "partial": ({"e": 1}, {"partialFilterExpression": {"a": 1}}), "simple": ({"e": 1}, {"collation": {"locale": "simple"}}), "version 0": ({"e": 1}, {"v": 0}), "version 3": ({"e": 1}, {"v": 3})}.items():
    index("Collation", f"an index of version 1, {t}", mk(more[0], **{"v": 1, **more[1]}), {"listIndexes": "c"}, setup={"c": {"options": {"collation": {"locale": "fr"}}}}, fails="maybe")

DOUBLES = {"c": {"docs": [{"_id": 1, "a": 1}, {"_id": 2, "a": 1}, {"_id": 3, "a": 2}, {"_id": 4, "b": 1}, {"_id": 5}], "indexes": [{"key": {"a": 1}, "name": "a"}]}}
index("prepareUnique", "from doubles to a unique index", no({"collMod": "c", "index": {"name": "a", "unique": True}}), {"collMod": "c", "index": {"name": "a", "prepareUnique": True}}, no({"collMod": "c", "index": {"name": "a", "unique": True}}), no({"insert": "c", "documents": [{"_id": 9, "a": 1}]}), no(upd({"$set": {"a": 1}}, {"_id": 3})),
      upd({"$set": {"b": 7}}, {"_id": 1}), {"delete": "c", "deletes": [{"q": {"_id": {"$in": [2, 5]}}, "limit": 0}]}, {"collMod": "c", "index": {"name": "a", "unique": True}, "dryRun": True}, {"collMod": "c", "index": {"name": "a", "unique": True}}, {"collMod": "c", "index": {"name": "a", "unique": True}}, {"listIndexes": "c"}, setup=DOUBLES)
others("collMod", {t: {"collMod": "c", **o} for t, o in {
    "unique without prepareUnique": {"index": {"keyPattern": {"a": 1}, "unique": True}}, "a key of 1.0": {"index": {"keyPattern": {"a": 1.0}, "hidden": True}}, "a key of another direction": {"index": {"keyPattern": {"a": -1}, "hidden": True}}, "unique is false": {"index": {"keyPattern": {"a": 1}, "unique": False}}, "unique and hidden": {"index": {"keyPattern": {"a": 1}, "unique": True, "hidden": True}},
    "dryRun and hidden": {"index": {"keyPattern": {"a": 1}, "hidden": True}, "dryRun": True}, "dryRun and unique and more": {"index": {"keyPattern": {"a": 1}, "unique": True}, "validationLevel": "off", "dryRun": True}, "forceNonUnique": {"index": {"keyPattern": {"a": 1}, "forceNonUnique": True}}, "the _id index": {"index": {"name": "_id_", "hidden": True}},
    "no index of that name": {"index": {"name": "zz", "hidden": True}}, "a name and a key": {"index": {"name": "a", "keyPattern": {"a": 1}, "hidden": True}}, "neither name nor key": {"index": {"hidden": True}}, "nothing to do": {"index": {"name": "a"}}, "expires": {"index": {"name": "a", "expireAfterSeconds": 100}}, "hidden twice": {"index": {"name": "a", "hidden": False}}}.items()}, after=[{"listIndexes": "c"}], setup=DOUBLES, fails="maybe")
index("Multikey (arrays)", "two lists in one index", mk(SON([("l", 1), ("m", 1)])), {"insert": "c", "documents": [{"_id": 7, "l": [1], "m": [2]}]}, {"insert": "c", "documents": [{"_id": 8, "l": [], "m": []}]}, {"insert": "c", "documents": [{"_id": 9, "l": [1], "m": 2}]}, setup=ONE, fails="maybe")
for t, p in {"a list": [1], "a list of documents": [{"z": 1}], "a document with a list": {"y": [1]}, "nothing": None, "a list of lists": [[1]]}.items():
    index("Text", f"a field before it is {t}", mk(SON([("x", 1), ("a", "text")])), {"insert": "c", "documents": [{"_id": 7, "x": p, "a": "hi"}]}, {"find": "c", "filter": {"$text": {"$search": "hi"}, "x": p}}, {"find": "c", "filter": {"$text": {"$search": "hi"}, "x": 1}}, {"find": "c", "filter": {"$text": {"$search": "hi"}}}, setup=ONE, fails="maybe")

# ---------------------------------------------------------------- places that can't be indexed

SQUARE = {"type": "Polygon", "coordinates": [[[0, 0], [0, 1], [1, 1], [1, 0], [0, 0]]]}
CRS = {n: {"type": "name", "properties": {"name": v}} for n, v in {"usual": "urn:ogc:def:crs:OGC:1.3:CRS84", "EPSG": "EPSG:4326", "strict": "urn:x-mongodb:crs:strictwinding:EPSG:4326", "unknown": "foo"}.items()}
PLACES = {"null": None, "a number": 5, "an empty document": {}, "an empty list": [], "text": "s", "a pair": [0, 0], "another document": {"a": 1}, "far to the east": {"type": "Point", "coordinates": [200, 0]}, "beyond the pole": {"type": "Point", "coordinates": [0, 91]}, "a point with one number": {"type": "Point", "coordinates": [1]}, "a point of text": {"type": "Point", "coordinates": ["a", "b"]},
          "an unknown kind": {"type": "Foo", "coordinates": [1, 1]}, "a line of one point": {"type": "LineString", "coordinates": [[0, 0]]}, "a line of the same points": {"type": "LineString", "coordinates": [[0, 0], [0, 0]]}, "an open ring": {"type": "Polygon", "coordinates": [[[0, 0], [0, 1], [1, 1], [1, 0]]]}, "a ring that crosses itself": {"type": "Polygon", "coordinates": [[[0, 0], [1, 1], [0, 1], [1, 0], [0, 0]]]},
          "a polygon without a ring": {"type": "Polygon", "coordinates": []}, "a hole outside": {"type": "Polygon", "coordinates": [SQUARE["coordinates"][0], [[5, 5], [5, 6], [6, 6], [5, 5]]]}, "several points": {"type": "MultiPoint", "coordinates": [[0, 0], [1, 1]]}, "an empty collection": {"type": "GeometryCollection", "geometries": []}, "a pair of text": ["a", 1], "x and y": {"x": 1, "y": 2}, "three numbers": [1, 2, 3], "too far for a pair": [181, 0],
          "decimal": [Decimal128("1"), 2], "endless": [float("inf"), 1], "pairs in a list": [[0, 0], [1, 1]], **{f"a point, reference system {n}": {"type": "Point", "coordinates": [0, 0], "crs": c} for n, c in CRS.items()}, **{f"a square, reference system {n}": {**SQUARE, "crs": c} for n, c in CRS.items()}}
for t, p in PLACES.items():
    for v in ({"2dsphereIndexVersion": 3}, {"2dsphereIndexVersion": 2}):
        index("2dsphere", f"version {v['2dsphereIndexVersion']}, a value that is {t}", mk({"p": "2dsphere"}, **v), {"insert": "c", "documents": [{"_id": 7, "p": p}]}, setup=ONE, fails="maybe")
    index("2d", f"a value that is {t}", mk({"p": "2d"}), {"insert": "c", "documents": [{"_id": 7, "p": p}]}, setup=ONE, fails="maybe")

# ---------------------------------------------------------------- views

FR, FIL, SIMPLE = {"locale": "fr"}, {"locale": "fil"}, {"locale": "simple"}
SHOWN = {"c": [{"_id": 1, "a": "x"}, {"_id": 2, "a": "X"}], "v": {"options": {"viewOn": "c", "pipeline": [], "collation": FR}}, "w": {"options": {"viewOn": "c", "pipeline": []}}}
for v in ("v", "w"):
    for t, col in {"none": None, "another": FIL, "the same": FR, "simple": SIMPLE}.items():
        for n, cmd in {"count": {"count": v}, "distinct": {"distinct": v, "key": "a"}, "find": {"find": v}, "aggregate": agg(on=v), "mapReduce": {"mapReduce": v, "map": Code("function() { emit(1, 1); }"), "reduce": Code("function() { return 1; }"), "out": {"inline": 1}}}.items():
            write(n, f"a view {'with' if v == 'v' else 'without'} a collation, asked with {t}", {**cmd, **({"collation": col} if col else {})}, setup=SHOWN, fails="maybe", unordered=True)
kind("Views", "views with other collations", *({"create": n, "viewOn": on, "pipeline": [], **({"collation": c} if c else {})} for n, on, c in (("a", "v", None), ("b", "v", FR), ("d", "v", FIL), ("e", "w", None), ("f", "w", FR), ("g", "zz", FR))), agg({"$lookup": {"from": "v", "pipeline": [], "as": "x"}}), agg({"$unionWith": "v"}),
     agg({"$graphLookup": {"from": "v", "startWith": 1, "connectFromField": "a", "connectToField": "a", "as": "x"}}), setup=SHOWN, fails="maybe", state=False)
TOWER = [{"create": f"v{i}", "viewOn": f"v{i - 1}" if i > 1 else "c", "pipeline": []} for i in range(1, 23)]
DOWN = [{"create": f"d{i}", "viewOn": f"d{i + 1}", "pipeline": []} for i in range(24, 0, -1)]
kind("Views", "a tower that is too high", *TOWER, {"find": "v20"}, {"find": "v19", "filter": {"a": 1}}, setup=ONE, fails="maybe", state=False)
kind("Views", "a tower built from the top", *DOWN, *({"find": f"d{i}"} for i in (1, 5, 6, 20)), {"count": "d1"}, {"distinct": "d1", "key": "a"}, setup=ONE, fails="maybe", state=False)
kind("Views", "a tower that is too high, from other stages", *DOWN, agg({"$lookup": {"from": "d1", "pipeline": [], "as": "x"}}), agg({"$unionWith": "d1"}), agg({"$facet": {"x": [{"$lookup": {"from": "d1", "pipeline": [], "as": "x"}}]}}), agg({"$graphLookup": {"from": "d1", "startWith": 1, "connectFromField": "a", "connectToField": "a", "as": "x"}}),
     {"create": "z", "viewOn": "c", "pipeline": [{"$lookup": {"from": "d1", "pipeline": [], "as": "x"}}]}, setup=ONE, fails="maybe", state=False)
kind("Views", "views in a circle", *({"create": n, "viewOn": on, "pipeline": p} for n, on, p in (("a", "b", []), ("b", "a", []), ("e", "e", []), ("f", "c", [{"$lookup": {"from": "f", "pipeline": [], "as": "q"}}]), ("g", "c", [{"$unionWith": "g"}]), ("h", "c", [{"$facet": {"x": [{"$graphLookup": {"from": "h", "startWith": 1, "connectFromField": "a", "connectToField": "a", "as": "x"}}]}}]))),
     {"collMod": "a", "viewOn": "a", "pipeline": []}, setup=ONE, fails="maybe")
kinds("Views", {f"on {n}": {"create": "v", "viewOn": n, "pipeline": []} for n in ("system.buckets.foo", "system.views", "system.profile", "system.js", "system.x", "", "a$b", ".a")}, fails="maybe", state=False)
kinds("Views", {f"renaming, {t}": {"renameCollection": f"@db.{a}", "to": f"@db.{b}", "$db": "admin", **o} for t, (a, b, o) in {"onto a view": ("c", "v", {}), "onto a view, dropTarget": ("c", "v", {"dropTarget": True}), "a view": ("v", "z", {}), "onto itself": ("c", "c", {}), "from nothing onto a view": ("zz", "v", {})}.items()}, setup=SHOWN, ok=False)
for t, cmd in {"insert": {"insert": "w", "documents": [{}]}, "update": upd({"$set": {"a": 1}}, coll="w"), "delete": {"delete": "w", "deletes": [{"q": {}, "limit": 0}]}, "findAndModify": {"findAndModify": "w", "remove": True}, "createIndexes": mk({"a": 1}, "w"), "dropIndexes": {"dropIndexes": "w", "index": "*"}, "listIndexes": {"listIndexes": "w"},
               "collMod with a validator": {"collMod": "w", "validator": {"a": 1}}, "collMod without a pipeline": {"collMod": "w", "viewOn": "c"}, "collMod of a collection to a view": {"collMod": "c", "viewOn": "c", "pipeline": []}, "$out": agg({"$out": "w"}), "$merge": agg({"$merge": "w"}), "validate": {"validate": "w"}, "compact": {"compact": "w"}, "$where": {"find": "w", "filter": {"$near": 1}},
               "$natural": {"find": "w", "sort": {"$natural": 1}}, "$elemMatch in a projection": {"find": "w", "projection": {"a": {"$elemMatch": {"b": 1}}}}, "positional projection": {"find": "w", "filter": {"a": 1}, "projection": {"a.$": 1}}, "$slice": {"find": "w", "projection": {"a": {"$slice": 1}}}, "min": {"find": "w", "min": {"_id": 1}, "hint": {"_id": 1}},
               "returnKey": {"find": "w", "returnKey": True}, "tailable": {"find": "w", "tailable": True}, "storageStats": agg({"$collStats": {"storageStats": {}}}, on="w"), "collStats": {"collStats": "w"}, "createIndexes of _id": mk({"_id": 1}, "w"), "convertToCapped": {"convertToCapped": "w", "size": 5000}}.items():
    kind("Views", f"what a view can't do: {t}", cmd, setup=SHOWN, fails="maybe", **({"only": ["ok"]} if t in ("compact", "collStats") else {}))

# ---------------------------------------------------------------- time series

SERIES = {"t": {"options": {"timeseries": {"timeField": "t", "metaField": "m"}, "collation": {"locale": "en", "strength": 2}}, "docs": [{"_id": i, "t": DAY + datetime.timedelta(minutes=i), "m": "ab"[i % 2], "a": i} for i in range(6)]}}
ALL = {"find": "t", "sort": {"_id": 1}}
for n, make in {"find": lambda f: {"find": "t", "filter": f}, "count": lambda f: {"count": "t", "query": f}, "distinct": lambda f: {"distinct": "t", "key": "a", "query": f}, "aggregate": lambda f: agg({"$match": f}, on="t"), "delete": lambda f: {"delete": "t", "deletes": [{"q": f, "limit": 0}]}, "update": lambda f: upd({"$set": {"m": 1}}, f, "t", multi=True)}.items():
    kinds("Time series", {f"{n} with {t}": make(f) for t, f in {"$where": {"$where": "return true"}, "$text": {"$text": {"$search": "x"}}, "$near of a pair": {"p": {"$near": [1, 2]}}, "$near of a point": {"p": {"$near": {"$geometry": {"type": "Point", "coordinates": [1, 2]}}}}, "the collation": {"m": "A"}, "$expr": {"$expr": {"$eq": ["$m", "A"]}}}.items()}, after=[ALL], setup=SERIES, any_fields=True, state=False, fails="maybe", unordered=True)
MORE = {"createIndexes": "t", "indexes": [{"key": {"a": 1}, "name": "a"}, {"key": {"m": 1}, "name": "m"}, {"key": {"t": 1}, "name": "t"}, {"key": {"b": 1}, "name": "b", "collation": {"locale": "simple"}}]}
kind("Time series", "its indexes have the collation", MORE, {"listIndexes": "t"}, ALL, setup=SERIES, any_fields=True, state=False)
kinds("Time series", {f"collMod of the index {n}, {o}": {"collMod": "t", "index": {"name": n, **o}} for n in ("a", "m", "t", "m_1_t_1") for o in ({"expireAfterSeconds": 100}, {"hidden": True}, {"unique": True}, {"prepareUnique": True})}, before=[MORE], after=[{"listIndexes": "t"}, ALL], setup=SERIES, any_fields=True, state=False, fails="maybe")
kinds("Time series", {f"an index that is {t}": {"createIndexes": "t", "indexes": [{"key": k, "name": "i", **o}]} for t, (k, o) in {"unique": ({"m": 1}, {"unique": True}), "sparse": ({"m": 1}, {"sparse": True}), "text": ({"m": "text"}, {}), "hashed": ({"m": "hashed"}, {}), "wildcard": ({"$**": 1}, {}), "2d of a measurement": ({"a": "2d"}, {}), "2dsphere": ({"p": "2dsphere"}, {}), "prepareUnique": ({"m": 1}, {"prepareUnique": True}),
      "expiring by time": ({"t": 1}, {"expireAfterSeconds": 100}), "expiring by time, partial": ({"t": 1}, {"expireAfterSeconds": 100, "partialFilterExpression": {"m": "a"}}), "expiring by something else": ({"a": 1}, {"expireAfterSeconds": 100}), "clustered": ({"_id": 1}, {"clustered": True, "unique": True}), "of _id": ({"_id": 1}, {}), "partial by a measurement": ({"m": 1}, {"partialFilterExpression": {"a": {"$gt": 1}}}), "descending": ({"t": -1}, {}), "two lists": ({"a": 1, "b": 1}, {})}.items()}, after=[{"listIndexes": "t"}, ALL], setup=SERIES, any_fields=True, state=False, fails="maybe")
kinds("Time series", {t: c for t, c in {"a view on its buckets": {"create": "v", "viewOn": "system.buckets.t", "pipeline": []}, "a capped one": {"create": "x", "capped": True, "size": 5000, "timeseries": {"timeField": "t"}}, "with a validator": {"create": "x", "validator": {"a": 1}, "timeseries": {"timeField": "t"}}, "without a time field": {"create": "x", "timeseries": {}}, "a dot in the time field": {"create": "x", "timeseries": {"timeField": "a.b"}},
      "both fields the same": {"create": "x", "timeseries": {"timeField": "t", "metaField": "t"}}, "_id as meta field": {"create": "x", "timeseries": {"timeField": "t", "metaField": "_id"}}, "an unknown granularity": {"create": "x", "timeseries": {"timeField": "t", "granularity": "days"}}, "one bucket limit alone": {"create": "x", "timeseries": {"timeField": "t", "bucketMaxSpanSeconds": 100}}, "renaming": {"renameCollection": "@db.t", "to": "@db.u", "$db": "admin"},
      "an insert without the time": {"insert": "t", "documents": [{"m": 1}]}, "an insert with text as time": {"insert": "t", "documents": [{"t": "x"}]}, "a time in 1900": {"insert": "t", "documents": [{"_id": 1, "t": datetime.datetime(1900, 1, 1)}]}, "findAndModify": {"findAndModify": "t", "query": {"a": 1}, "update": {"$set": {"a": 2}}}, "an upsert": upd({"$set": {"a": 1}}, {"m": "z"}, "t", upsert=True), "one update": upd({"$set": {"m": 1}}, {"m": "a"}, "t"),
      "an update of a measurement": upd({"$set": {"a": 1}}, {"m": "a"}, "t", multi=True), "an update by a measurement": upd({"$set": {"m": 1}}, {"a": 1}, "t", multi=True), "a replacement": upd({"m": 1}, {"m": "a"}, "t"), "deleting one": {"delete": "t", "deletes": [{"q": {"m": "a"}, "limit": 1}]}, "deleting by a measurement": {"delete": "t", "deletes": [{"q": {"a": 1}, "limit": 0}]}, "convertToCapped": {"convertToCapped": "t", "size": 5000}, "a tailable cursor": {"find": "t", "tailable": True}}.items()}, after=[ALL], setup=SERIES, any_fields=True, state=False, fails="maybe")

# ---------------------------------------------------------------- a collection by its id; names that change under a cursor

ID = {"run": {"listCollections": 1, "filter": {"name": "c"}}, "as": "l", "only": ["ok"]}
UUID, WRONG = Ref("l.cursor.firstBatch.0.info.uuid"), Binary(uuid.UUID(int=0x11111111111111111111111111111111).bytes, 4)
for w, u in {"its id": UUID, "an id that isn't there": WRONG}.items():
    for n, cmd in {"find": {"find": u}, "count": {"count": u}, "distinct": {"distinct": u, "key": "a"}, "listIndexes": {"listIndexes": u}, "aggregate": agg(on=u), "insert": {"insert": u, "documents": [{"_id": 9}]}, "update": upd({"$set": {"b": 1}}, coll=u), "delete": {"delete": u, "deletes": [{"q": {}, "limit": 1}]}, "findAndModify": {"findAndModify": u, "remove": True},
                   "createIndexes": mk({"b": 1}, u), "dropIndexes": {"dropIndexes": u, "index": "b"}, "collStats": {"collStats": u}, "validate": {"validate": u}, "drop": {"drop": u}, "collMod": {"collMod": u}, "create": {"create": u}}.items():
        (write if n in ("find", "count", "distinct", "aggregate", "insert", "update", "delete", "findAndModify") else other)(n, f"a collection by {w}", ID, cmd, setup=ONE, fails="maybe", ignore=["cursor.ns"])
TEN = {"c": {"docs": [{"_id": i, "a": i} for i in range(10)], "indexes": [{"key": {"a": 1}, "name": "a"}]}, "k": {"options": {"capped": True, "size": 100000}, "docs": [{"_id": i} for i in range(10)]}, "v": {"options": {"viewOn": "c", "pipeline": []}}}
OPEN = {"collection": {"find": "c", "batchSize": 2}, "index": {"find": "c", "filter": {"a": {"$gte": 0}}, "batchSize": 2}, "pipeline": {"aggregate": "c", "pipeline": [{"$match": {"a": {"$gte": 0}}}], "cursor": {"batchSize": 2}}}
DEEDS = {"dropped": {"drop": "c"}, "renamed": {"renameCollection": "@db.c", "to": "@db.d", "$db": "admin"}, "made capped": {"convertToCapped": "c", "size": 5000}, "its index dropped": {"dropIndexes": "c", "index": "a"}, "its index hidden": {"collMod": "c", "index": {"name": "a", "hidden": True}}, "an index more": mk({"b": 1}), "the database dropped": {"dropDatabase": 1}, "emptied": {"delete": "c", "deletes": [{"q": {}, "limit": 0}]},
         "a validator": {"collMod": "c", "validator": {"a": {"$exists": True}}}, "changed": upd({"$set": {"a": -5}}, multi=True)}
for t, deed in DEEDS.items():
    for o, cmd in OPEN.items():
        write("getMore", f"an open cursor of a {o}, then: {t}", {"run": cmd, "as": "f"}, deed, {"getMore": Ref("f.cursor.id"), "collection": "c"}, setup=TEN, fails="maybe", state=False)
write("getMore", "the view of a cursor is dropped", {"run": {"find": "v", "batchSize": 2}, "as": "f"}, {"drop": "v"}, {"getMore": Ref("f.cursor.id"), "collection": "v", "batchSize": 2}, setup=TEN)
write("getMore", "a capped collection is made anew", {"run": {"find": "k", "batchSize": 2}, "as": "f"}, {"convertToCapped": "k", "size": 5000}, {"getMore": Ref("f.cursor.id"), "collection": "k"}, setup=TEN, fails="maybe")
for t, o in {"another collection": {"collection": "zz"}, "batchSize 0": {"collection": "c", "batchSize": 0}, "a negative batchSize": {"collection": "c", "batchSize": -1}, "a time limit": {"collection": "c", "maxTimeMS": 100}, "no time limit": {"collection": "c", "maxTimeMS": 0}, "no collection": {}, "an unknown option": {"collection": "c", "foo": 1}}.items():
    write("getMore", f"checks: {t}", {"run": OPEN["collection"], "as": "f"}, {"getMore": Ref("f.cursor.id"), **o}, setup=TEN, fails="maybe")

CASES = [c for cases in LISTS for c in cases]
