"""Commands on collections and databases: every option, wrong values, and one after another."""
import re

from bson import Binary, Int64, ObjectId, Timestamp

from cases._make import maker, no, taken
from lib import Ref

CASES, case, table = maker("Other commands")
DOCS = [{"_id": i, "a": i % 7, "s": "x" * i} for i in range(50)]
SETUP = {"c": {"docs": DOCS, "indexes": [{"key": {"a": 1}, "name": "a_1"}, {"key": {"s": 1, "a": -1}, "name": "s_1_a_-1", "sparse": True}]}}
LIST = {"run": {"listCollections": 1}, "all": True, "unordered": True, "ignore": ["documents.*.info.uuid"]}
INDEXES = {"run": {"listIndexes": "c"}, "all": True, "unordered": True}
MISSING = {"listIndexes": "nope"}
WRONG_NAMES = {"name empty": "", "name a number": 5, "name null": None, "name with a dollar sign": "a$b", "name that starts with a dot": ".a", "name with a zero": "a\0b", "name of 300 characters": "x" * 300, "name a document": {"a": 1}, "name true": True}


def view(steps):
    """The view v, for the rows that use it."""
    return [{"create": "v", "viewOn": "c"}] if "'v'" in repr(steps) or "@db.v" in repr(steps) else []


def wrong(cmd, skip=(), ignored=False, **options):
    """Names that no command takes, and an option that none knows, which a few commands ignore."""
    table(cmd, {f"collection {t}": {cmd: n, **options} for t, n in WRONG_NAMES.items() if t not in skip}, setup=SETUP, ok=False)
    case(cmd, "option that no command knows", (taken if ignored else no)({cmd: "c", **options, "nope": 1}), setup=SETUP)


# ---- create ----
table("create", {
    "plain": {"create": "n"}, "capped": {"create": "n", "capped": True, "size": 10000}, "capped with max": {"create": "n", "capped": True, "size": 10000, "max": 5}, "size rounded up": {"create": "n", "capped": True, "size": 1}, "size a double": {"create": "n", "capped": True, "size": 5000.7}, 
    "name with dots": {"create": "a.b.c"}, "name with spaces": {"create": " a b "}, "name in other scripts": {"create": "данные_数据"}, "comment and writeConcern": {"create": "n", "comment": "x", "writeConcern": {"w": 1}}, "validator": {"create": "n", "validator": {"a": {"$gt": 1}}, "validationLevel": "moderate", "validationAction": "warn"},
    "idIndex": {"create": "n", "idIndex": {"key": {"_id": 1}, "name": "_id_"}}, "clustered": {"create": "n", "clusteredIndex": {"key": {"_id": 1}, "unique": True, "name": "by id"}}, "expireAfterSeconds on clustered": {"create": "n", "clusteredIndex": {"key": {"_id": 1}, "unique": True}, "expireAfterSeconds": 100},
    "storageEngine empty": {"create": "n", "storageEngine": {}}, "indexOptionDefaults": {"create": "n", "indexOptionDefaults": {"storageEngine": {}}}, "changeStreamPreAndPostImages": {"create": "n", "changeStreamPreAndPostImages": {"enabled": True}}, "collation simple": {"create": "n", "collation": {"locale": "simple"}},
    "view": {"create": "n", "viewOn": "c", "pipeline": [{"$match": {"a": 1}}]}, "view without a pipeline": {"create": "n", "viewOn": "c"}, "time series": {"create": "n", "timeseries": {"timeField": "t", "metaField": "m"}}, "the same twice": [{"create": "n"}, {"create": "n"}], "the same capped twice": [{"create": "n", "capped": True, "size": 4096}] * 2,
    "maxTimeMS": {"create": "n", "maxTimeMS": 10000},
}, after=[LIST], setup=SETUP)
table("create", {
    "capped without a size": {"create": "n", "capped": True}, "capped false with a size": {"create": "n", "capped": False, "size": 100}, "size without capped": {"create": "n", "size": 100}, "max without capped": {"create": "n", "max": 100}, "size zero": {"create": "n", "capped": True, "size": 0}, "size below zero": {"create": "n", "capped": True, "size": -5}, "size a text": {"create": "n", "capped": True, "size": "big"},
    "size too large": {"create": "n", "capped": True, "size": Int64(1 << 60)}, "max too large": {"create": "n", "capped": True, "size": 4096, "max": Int64(1 << 40)}, "capped a text": {"create": "n", "capped": "yes", "size": 4096}, "validator a text": {"create": "n", "validator": "a"}, "validator with an unknown operator": {"create": "n", "validator": {"a": {"$nope": 1}}},
    "validator with $where": {"create": "n", "validator": {"$where": "1"}}, "validationLevel unknown": {"create": "n", "validationLevel": "some"}, "validationAction unknown": {"create": "n", "validationAction": "stop"}, "exists with other options": [{"create": "c", "capped": True, "size": 4096}], "autoIndexId": {"create": "n", "autoIndexId": False}, "temp": {"create": "n", "temp": True},
    "idIndex on another field": {"create": "n", "idIndex": {"key": {"a": 1}, "name": "_id_"}}, "clustered on another field": {"create": "n", "clusteredIndex": {"key": {"a": 1}, "unique": True}}, "clustered not unique": {"create": "n", "clusteredIndex": {"key": {"_id": 1}, "unique": False}}, "clustered and capped": {"create": "n", "clusteredIndex": {"key": {"_id": 1}, "unique": True}, "capped": True, "size": 4096},
    "expireAfterSeconds on a plain one": {"create": "n", "expireAfterSeconds": 5}, "view with a size": taken({"create": "n", "viewOn": "c", "capped": True, "size": 4096}), "view with $out": {"create": "n", "viewOn": "c", "pipeline": [{"$out": "x"}]}, "view with an unknown stage": {"create": "n", "viewOn": "c", "pipeline": [{"$nope": 1}]}, "pipeline without viewOn": {"create": "n", "pipeline": []},
    "view on itself": {"create": "n", "viewOn": "n", "pipeline": []}, "view over a collection": {"create": "c", "viewOn": "d"}, "system name": {"create": "system.nope"}, "storageEngine unknown": {"create": "n", "storageEngine": {"rocks": {}}}, "collation unknown": {"create": "n", "collation": {"locale": "zz"}}, "flags": taken({"create": "n", "flags": 1}), "in the local database's oplog": {"create": "oplog.rs", "$db": "local"},
    "database name with a dot": {"create": "n", "$db": "a.b"}, "database name empty": {"create": "n", "$db": ""}, "database name with a slash": {"create": "n", "$db": "a/b"}, "database name of 70 characters": {"create": "n", "$db": "d" * 70}, "database name with a space": {"create": "n", "$db": "a b"}, "database name with a dollar sign": {"create": "n", "$db": "$d"},
}, after=[LIST], setup=SETUP, ok=False)
wrong("create")
case("create", "a database that differs only in capitals", {"create": "n", "$db": "@db_x"}, no({"create": "n", "$db": "@db_X"}), {"dropDatabase": 1, "$db": "@db_x"})

# ---- drop, dropDatabase ----
case("drop", "with indexes", {"drop": "c"}, LIST, no({"listIndexes": "c"}), {"count": "c"}, {"insert": "c", "documents": [{"_id": 1}]}, INDEXES, setup=SETUP)
case("drop", "that does not exist", {"drop": "nope"}, {"drop": "nope", "$db": "@db_nope"}, setup=SETUP)
case("drop", "a view", {"create": "v", "viewOn": "c"}, {"drop": "v"}, {"count": "c"}, LIST, setup=SETUP)
case("drop", "the collection under a view", {"create": "v", "viewOn": "c"}, {"drop": "c"}, {"find": "v"}, LIST, setup=SETUP)
case("drop", "with an open cursor", {"run": {"find": "c", "batchSize": 2}, "as": "f", "ignore": ["cursor.id"]}, {"drop": "c"}, no({"getMore": Ref("f.cursor.id"), "collection": "c"}), setup=SETUP)
case("drop", "comment, writeConcern and maxTimeMS", {"drop": "c", "comment": 1, "writeConcern": {"w": 1}, "maxTimeMS": 10000}, setup=SETUP)
case("drop", "system collections", {"insert": "system.js", "documents": [{"_id": "f", "value": 1}]}, {"drop": "system.js"}, setup=SETUP)
wrong("drop", skip=("name with a dollar sign", "name that starts with a dot", "name of 300 characters"))
case("dropDatabase", "with a view", {"create": "v", "viewOn": "c"}, {"dropDatabase": 1}, LIST, setup=SETUP)
case("dropDatabase", "with collections and indexes", {"dropDatabase": 1}, LIST, {"insert": "c", "documents": [{"_id": 1}]}, INDEXES, setup=SETUP)
case("dropDatabase", "that does not exist", {"dropDatabase": 1, "$db": "@db_nope"}, {"dropDatabase": 1, "comment": "x", "writeConcern": {"w": "majority"}, "$db": "@db_nope"})
case("dropDatabase", "argument of another type", {"dropDatabase": 1.0}, no({"dropDatabase": "x"}), no({"dropDatabase": 2}), no({"dropDatabase": None}), setup=SETUP)
case("dropDatabase", "unknown option", no({"dropDatabase": 1, "x": 1}), LIST, setup=SETUP)
case("dropDatabase", "admin", no({"dropDatabase": 1, "$db": "admin"}))
case("dropDatabase", "local", {"dropDatabase": 1, "$db": "local"}, alone=True)
case("dropDatabase", "with an open cursor", {"run": {"find": "c", "batchSize": 2}, "as": "f", "ignore": ["cursor.id"]}, {"dropDatabase": 1}, no({"getMore": Ref("f.cursor.id"), "collection": "c"}), setup=SETUP)

# ---- renameCollection ----
to = lambda a, b, **more: {"renameCollection": a, "to": b, "$db": "admin", **more}
table("renameCollection", {
    "plain": to("@db.c", "@db.n"), "dropTarget false": to("@db.c", "@db.n", dropTarget=False), "over another": to("@db.c", "@db.d", dropTarget=True), "to another database": [to("@db.c", "@db_2.c"), {"count": "c", "$db": "@db_2"}, {"run": {"listIndexes": "c", "$db": "@db_2"}, "unordered": True, "ignore": ["cursor.id"]}, {"dropDatabase": 1, "$db": "@db_2"}],
    "to a name with dots": to("@db.c", "@db.x.y.z"), "there and back": [to("@db.c", "@db.n"), to("@db.n", "@db.c")], "comment and writeConcern": to("@db.c", "@db.n", comment="x", writeConcern={"w": 1}), "one that a view reads": [{"create": "v", "viewOn": "c"}, to("@db.c", "@db.n"), {"find": "v"}],
    "dropTarget that is not there": to("@db.c", "@db.n", dropTarget=True),
}, after=[LIST, {"count": "d"}], setup={**SETUP, "d": [{"_id": "d"}]})
table("renameCollection", {
    "that does not exist": to("@db.nope", "@db.n"), "to itself": to("@db.c", "@db.c"), "over another without dropTarget": to("@db.c", "@db.d"), "outside admin": {"renameCollection": "@db.c", "to": "@db.n"}, "no to": {"renameCollection": "@db.c", "$db": "admin"}, "no database": to("c", "n"), "to without a database": to("@db.c", "n"),
    "to with an empty name": to("@db.c", "@db."), "to with a dollar sign": to("@db.c", "@db.a$b"), "to that starts with a dot": to("@db.c", "@db..a"), "to of 300 characters": to("@db.c", "@db." + "x" * 300), "to a number": to("@db.c", 5), "from a number": to(5, "@db.n"), "to a system collection": to("@db.c", "@db.system.nope"), "from a system collection": to("@db.system.nope", "@db.n"),
    "unknown option": to("@db.c", "@db.n", x=1), "dropTarget a text": to("@db.c", "@db.d", dropTarget="yes"), "a view": [{"renameCollection": "@db.v", "to": "@db.w", "$db": "admin"}], "stayTemp": to("@db.c", "@db.n", stayTemp="x"),
}, before=view, after=[LIST], setup={**SETUP, "d": [{"_id": "d"}]}, ok=False)
case("renameCollection", "with an open cursor", {"run": {"find": "c", "batchSize": 2}, "as": "f", "ignore": ["cursor.id"]}, to("@db.c", "@db.n"), no({"getMore": Ref("f.cursor.id"), "collection": "c"}), setup=SETUP)

# ---- listCollections ----
MANY = {**SETUP, "d": [{"_id": 1}], "cap": {"options": {"capped": True, "size": 4096}}}
ID = {"unordered": True, "ignore": ["documents.*.info.uuid"], "all": True}
VIEW = [{"create": "v", "viewOn": "c", "pipeline": [{"$match": {}}]}]
for title, cmd in {"all": {}, "nameOnly": {"nameOnly": True}, "nameOnly false": {"nameOnly": False}, "authorizedCollections": {"nameOnly": True, "authorizedCollections": True}, "filter by name": {"filter": {"name": "c"}}, "filter by name and more": {"filter": {"name": {"$eq": "cap"}, "options.capped": True}}, "filter by a name that has another type": {"filter": {"name": "c", "type": "view"}},
                   "filter by names": {"filter": {"name": {"$in": ["v", "zz", "c", "cap", "c"]}}}, "filter by names and an expression": {"filter": {"name": {"$in": ["d", re.compile("^ca")]}}}, "filter by no names": {"filter": {"name": {"$in": []}}}, "filter by the names of system collections": {"filter": {"name": {"$in": ["system.views", "d"]}}, "nameOnly": True},
                   "filter by one name and by another": {"filter": {"$and": [{"name": {"$in": ["c", "d"]}}, {"name": {"$ne": "d"}}]}}, "filter by a name that is no text": {"filter": {"name": 5}}, "filter by type": {"filter": {"type": "view"}}, "filter by options": {"filter": {"options.capped": True}},
                   "filter by regular expression": {"filter": {"name": {"$regex": "^c"}}}, "filter with $or": {"filter": {"$or": [{"name": "d"}, {"type": "view"}]}}, "filter that finds none": {"filter": {"name": "zz"}}, "filter with nameOnly on options": {"filter": {"options.capped": True}, "nameOnly": True}, "filter on readOnly": {"filter": {"info.readOnly": False}},
                   "batchSize 1": {"cursor": {"batchSize": 1}}, "comment": {"comment": "x"}}.items():
    case("listCollections", title, {"run": {"listCollections": 1, **cmd}, **ID}, setup=MANY)
    case("listCollections", title + ", with a view", *VIEW, {"run": {"listCollections": 1, **cmd}, **ID}, setup=MANY)
case("listCollections", "batchSize 0", {"run": {"listCollections": 1, "cursor": {"batchSize": 0}}, "ignore": ["cursor.id"]}, setup=MANY)
case("listCollections", "of a database that does not exist", {"listCollections": 1, "$db": "@db_nope"})
table("listCollections", {"filter a text": {"listCollections": 1, "filter": "c"}, "filter with an unknown operator": {"listCollections": 1, "filter": {"name": {"$nope": 1}}}, "nameOnly a text": {"listCollections": 1, "nameOnly": "x"}, "batchSize below zero": {"listCollections": 1, "cursor": {"batchSize": -1}}, "cursor a number": {"listCollections": 1, "cursor": 1},
                          "unknown option": {"listCollections": 1, "x": 1}, "unknown cursor option": {"listCollections": 1, "cursor": {"x": 1}}}, setup=SETUP, ok=False)

# ---- listIndexes ----
for title, cmd in {"all": {}, "batchSize 1": {"cursor": {"batchSize": 1}}, "comment": {"comment": "x"}, "includeBuildUUIDs": {"includeBuildUUIDs": False}}.items():
    case("listIndexes", title, {"run": {"listIndexes": "c", **cmd}, "all": True, "unordered": True}, setup=SETUP)
case("listIndexes", "of an empty collection", {"create": "n"}, {"listIndexes": "n"})
table("listIndexes", {"of one that does not exist": MISSING, "of a view": [{"listIndexes": "v"}], "batchSize below zero": {"listIndexes": "c", "cursor": {"batchSize": -1}}, "cursor a text": {"listIndexes": "c", "cursor": "x"}}, before=view, setup=SETUP, ok=False)
wrong("listIndexes")

# ---- listDatabases ----
OURS = {"name": {"$regex": "^@db"}}
for title, cmd in {"filtered by name": {}, "nameOnly": {"nameOnly": True}, "authorizedDatabases": {"nameOnly": True, "authorizedDatabases": True}, "comment": {"comment": "x"}}.items():
    case("listDatabases", title, {"insert": "c", "documents": [{"_id": 1}], "$db": "@db_b"}, {"run": {"listDatabases": 1, "filter": OURS, "$db": "admin", **cmd}, "ignore": ["databases.*.sizeOnDisk", "totalSize", "totalSizeMb"], "sets": ["databases"]}, {"dropDatabase": 1, "$db": "@db_b"}, setup=SETUP)
case("listDatabases", "filter on empty", {"run": {"listDatabases": 1, "filter": {"$and": [OURS, {"empty": False}]}, "$db": "admin"}, "ignore": ["databases.*.sizeOnDisk", "totalSize", "totalSizeMb"]}, setup=SETUP)
case("listDatabases", "a database without collections is gone", {"drop": "c"}, {"run": {"listDatabases": 1, "filter": OURS, "nameOnly": True, "$db": "admin"}}, setup=SETUP)
table("listDatabases", {"outside admin": {"listDatabases": 1}, "filter a text": {"listDatabases": 1, "filter": "x", "$db": "admin"}, "filter with an unknown operator": {"listDatabases": 1, "filter": {"name": {"$nope": 1}}, "$db": "admin"}, "nameOnly a text": {"listDatabases": 1, "nameOnly": "x", "$db": "admin"}, "unknown option": {"listDatabases": 1, "x": 1, "$db": "admin"}}, ok=False)

# ---- createIndexes, dropIndexes: the commands; what each kind of index does is tested elsewhere ----
one = lambda key, name="n", **more: {"createIndexes": "c", "indexes": [{"key": key, "name": name, **more}]}
table("createIndexes", {
    "one": one({"b": 1}), "several": {"createIndexes": "c", "indexes": [{"key": {"b": 1}, "name": "b"}, {"key": {"d": -1}, "name": "d"}]}, "on a new collection": [{**one({"b": 1}), "createIndexes": "n"}, {"listIndexes": "n"}], "that is there already": one({"a": 1}, "a_1"), "the _id index": one({"_id": 1}, "_id_"),
    "one new, one there": {"createIndexes": "c", "indexes": [{"key": {"a": 1}, "name": "a_1"}, {"key": {"b": 1}, "name": "b"}]}, "comment and writeConcern": {**one({"b": 1}), "comment": "x", "writeConcern": {"w": 1}}, "ignoreUnknownIndexOptions": {**one({"b": 1}, nope=1), "ignoreUnknownIndexOptions": True},
    "background": one({"b": 1}, background=True), "v 2": one({"b": 1}, v=2), "v 1": one({"b": 1}, v=1), "hidden": one({"b": 1}, hidden=True), "direction 2.5": one({"b": 2.5}), "direction a long": one({"b": Int64(1)}), "ns": one({"b": 1}, ns="@db.c"),
}, after=[INDEXES], setup=SETUP)
table("createIndexes", {
    "commitQuorum without a replica set": {**one({"b": 1}), "commitQuorum": 0}, "twice in one command": {"createIndexes": "c", "indexes": [{"key": {"b": 1}, "name": "b"}] * 2},
    "no indexes field": {"createIndexes": "c"}, "indexes empty": {"createIndexes": "c", "indexes": []}, "indexes a document": {"createIndexes": "c", "indexes": {}}, "no key": {"createIndexes": "c", "indexes": [{"name": "n"}]}, "no name": {"createIndexes": "c", "indexes": [{"key": {"b": 1}}]}, "name empty": one({"b": 1}, ""), "name *": one({"b": 1}, "*"), "name a number": one({"b": 1}, 5),
    "name with a zero": one({"b": 1}, "a\0b"), "key empty": one({}), "key a text": one("b"), "direction 0": one({"b": 0}), "direction true": one({"b": True}), "direction null": one({"b": None}), "kind unknown": one({"b": "btree"}), "field empty": one({"": 1}), "field with a dollar sign": one({"$a": 1}), "field that ends with a dot": one({"a.": 1}), "field with two dots": one({"a..b": 1}),
    "the same name for another key": one({"b": 1}, "a_1"), "the same key under another name": one({"a": 1}, "other"), "the same with other options": one({"a": 1}, "a_1", unique=True), "the _id index under another name": one({"_id": 1}, "x", unique=False), "_id descending as _id_": one({"_id": -1}, "_id_"), "unknown index option": one({"b": 1}, nope=1), "unknown option": {**one({"b": 1}), "nope": 1}, "v 3": one({"b": 1}, v=3), "v 0": one({"b": 1}, v=0),
    "expireAfterSeconds below zero": one({"b": 1}, expireAfterSeconds=-1), "expireAfterSeconds a text": one({"b": 1}, expireAfterSeconds="5"), "expireAfterSeconds on two fields": one({"b": 1, "d": 1}, expireAfterSeconds=5), "sparse and partial": one({"b": 1}, sparse=True, partialFilterExpression={"b": 1}), "partial on _id": one({"_id": 1}, "_id_", partialFilterExpression={"b": 1}), "partialFilterExpression a text": one({"b": 1}, partialFilterExpression="b"),
    "33 fields": one({f"f{i}": 1 for i in range(33)}), "two arrays": [{"createIndexes": "e", "indexes": [{"key": {"x": 1, "y": 1}, "name": "xy"}]}], "duplicates under unique": one({"a": -1}, unique=True), "one good, one bad": {"createIndexes": "c", "indexes": [{"key": {"b": 1}, "name": "b"}, {"key": {"d": 0}, "name": "d"}]}, "on a view": {**one({"b": 1}), "createIndexes": "v"}, "commitQuorum of the wrong type": {**one({"b": 1}), "commitQuorum": {}},
    "hide the _id index": one({"_id": 1}, "_id_", hidden=True), "dropDups": one({"b": 1}, dropDups="x", unique="maybe"),
}, before=view, after=[INDEXES], setup={**SETUP, "e": [{"_id": 1, "x": [1], "y": [2]}]}, ok=False)
case("createIndexes", "64 indexes and no more", *[{"createIndexes": "n", "indexes": [{"key": {f"f{i}": 1}, "name": f"f{i}"} for i in range(63)]}], no({"createIndexes": "n", "indexes": [{"key": {"z": 1}, "name": "z"}]}))
wrong("createIndexes", indexes=[{"key": {"b": 1}, "name": "b"}])
drop = lambda i, **more: {"dropIndexes": "c", "index": i, **more}
table("dropIndexes", {"by name": drop("a_1"), "by key": drop({"a": 1}), "by compound key": drop({"s": 1, "a": -1}), "all": drop("*"), "a list of names": drop(["a_1", "s_1_a_-1"]), "a list of one": drop(["a_1"]), "comment and writeConcern": drop("a_1", comment=1, writeConcern={"w": 1}), "deleteIndexes": {"deleteIndexes": "c", "index": "a_1"}, "an empty list": drop([])},
      after=[INDEXES], setup=SETUP)
table("dropIndexes", {"name that does not exist": taken(drop("nope")), "key that does not exist": taken(drop({"zz": 1})), "key in another direction": taken(drop({"a": -1})), "the _id index by name": drop("_id_"), "the _id index by key": drop({"_id": 1}), "the _id index in a list": drop(["a_1", "_id_"]), "one of a list does not exist": taken(drop(["a_1", "nope"])), "* in a list": taken(drop(["*"])),
                      "no index field": {"dropIndexes": "c"}, "a number": drop(5), "null": drop(None), "numbers in a list": drop([1]), "of a collection that does not exist": {"dropIndexes": "nope", "index": "*"}, "of a view": {"dropIndexes": "v", "index": "*"}},
      before=view, after=[INDEXES], setup=SETUP, ok=False)
wrong("dropIndexes", index="a_1")

# ---- collMod ----
mod = lambda **o: {"collMod": "c", **o}
IX = lambda **o: {"collMod": "c", "index": o}
TTL = [{"createIndexes": "c", "indexes": [{"key": {"t": 1}, "name": "t_1", "expireAfterSeconds": 100}]}]
table("collMod", {
    "nothing": mod(), "expireAfterSeconds": IX(keyPattern={"t": 1}, expireAfterSeconds=500), "expireAfterSeconds by name": IX(name="t_1", expireAfterSeconds=500), "expireAfterSeconds to the same": IX(name="t_1", expireAfterSeconds=100), "expireAfterSeconds on an index without": IX(name="a_1", expireAfterSeconds=5), "expireAfterSeconds a double": IX(name="t_1", expireAfterSeconds=5.5),
    "hide": IX(name="a_1", hidden=True), "hide and show again": [IX(name="a_1", hidden=True), IX(name="a_1", hidden=False)], "hide what is hidden": [IX(name="a_1", hidden=True), IX(name="a_1", hidden=True)], "show what is not hidden": IX(name="a_1", hidden=False), "hide and expire at once": IX(name="t_1", hidden=True, expireAfterSeconds=9),
    "prepareUnique": IX(name="a_1", prepareUnique=True), "prepareUnique and back": [IX(name="a_1", prepareUnique=True), IX(name="a_1", prepareUnique=False)], "validator": mod(validator={"a": {"$lt": 100}}), "validator, then writes": [mod(validator={"a": {"$lt": 100}}), {"run": {"insert": "c", "documents": [{"_id": 100, "a": 500}]}, "fails": True}, {"insert": "c", "documents": [{"_id": 101, "a": 5}]}],
    "validator taken away": [mod(validator={"a": 1}), mod(validator={}), {"insert": "c", "documents": [{"_id": 100, "a": 500}]}], "validationLevel": mod(validationLevel="moderate"), "validationLevel off": mod(validationLevel="off"), "validationAction": mod(validationAction="warn"), "all three": mod(validator={"$jsonSchema": {"required": ["a"]}}, validationLevel="strict", validationAction="error"),
    "changeStreamPreAndPostImages": mod(changeStreamPreAndPostImages={"enabled": True}), "changeStreamPreAndPostImages off again": [mod(changeStreamPreAndPostImages={"enabled": True}), mod(changeStreamPreAndPostImages={"enabled": False})], "comment and writeConcern": mod(comment="x", writeConcern={"w": 1}),
}, before=TTL, after=[INDEXES, LIST], setup=SETUP)
case("collMod", "make an index unique", {"insert": "n", "documents": [{"_id": i, "k": i} for i in range(5)]}, {"createIndexes": "n", "indexes": [{"key": {"k": 1}, "name": "k_1"}]}, no({"collMod": "n", "index": {"name": "k_1", "unique": True}}), {"collMod": "n", "index": {"name": "k_1", "prepareUnique": True}}, {"run": {"insert": "n", "documents": [{"_id": 9, "k": 1}]}, "fails": True},
     {"collMod": "n", "index": {"name": "k_1", "unique": True}, "dryRun": True}, {"collMod": "n", "index": {"name": "k_1", "unique": True}}, {"run": {"insert": "n", "documents": [{"_id": 9, "k": 1}]}, "fails": True}, {"listIndexes": "n"})
case("collMod", "make an index unique over duplicates", {"collMod": "c", "index": {"name": "a_1", "prepareUnique": True}}, no({"collMod": "c", "index": {"name": "a_1", "unique": True}, "dryRun": True}), no({"collMod": "c", "index": {"name": "a_1", "unique": True}}), INDEXES, setup=SETUP)
case("collMod", "a view", {"create": "v", "viewOn": "c", "pipeline": [{"$match": {"a": 1}}]}, {"collMod": "v", "viewOn": "c", "pipeline": [{"$match": {"a": 2}}]}, {"count": "v"}, {"collMod": "v", "pipeline": []}, {"collMod": "v", "viewOn": "c"}, no({"collMod": "v", "viewOn": "v", "pipeline": []}), no({"collMod": "v", "validator": {}}), LIST, setup=SETUP)
case("collMod", "capped size and max", {"collMod": "k", "cappedSize": 100000}, {"collMod": "k", "cappedMax": 5}, {"insert": "k", "documents": [{"_id": i} for i in range(9)]}, {"run": {"find": "k"}}, {"collMod": "k", "cappedSize": 5000, "cappedMax": 0}, no({"collMod": "k", "cappedSize": 0}), no({"collMod": "c", "cappedSize": 5000}), LIST, setup={**SETUP, "k": {"options": {"capped": True, "size": 4096}}})
case("collMod", "expireAfterSeconds of a clustered collection", {"collMod": "k", "expireAfterSeconds": 50}, {"collMod": "k", "expireAfterSeconds": "off"}, no({"collMod": "k", "expireAfterSeconds": "on"}), no({"collMod": "k", "expireAfterSeconds": -1}), LIST, setup={"k": {"options": {"clusteredIndex": {"key": {"_id": 1}, "unique": True}}}})
case("collMod", "time series", {"collMod": "k", "timeseries": {"granularity": "minutes"}}, {"collMod": "k", "expireAfterSeconds": 100}, no({"collMod": "k", "timeseries": {"granularity": "seconds"}}), {"run": {"listCollections": 1, "filter": {"name": "k"}}, "ignore": ["cursor.firstBatch.*.info.uuid"]}, setup={"k": {"options": {"timeseries": {"timeField": "t", "granularity": "seconds"}}}}, state=False)
table("collMod", {
    "that does not exist": {"collMod": "nope"}, "index that does not exist": IX(name="nope", hidden=True), "key that does not exist": IX(keyPattern={"zz": 1}, hidden=True), "index without name and key": IX(hidden=True), "index with name and key": IX(name="a_1", keyPattern={"a": 1}, hidden=True), "index without a change": IX(name="a_1"), "index a text": mod(index="a_1"),
    "hide the _id index": IX(name="_id_", hidden=True), "expire the _id index": IX(name="_id_", expireAfterSeconds=5), "expire a compound index": IX(name="s_1_a_-1", expireAfterSeconds=5), "expireAfterSeconds below zero": IX(name="t_1", expireAfterSeconds=-5), "expireAfterSeconds a text": IX(name="t_1", expireAfterSeconds="5"), "unknown index field": IX(name="a_1", sparse=True),
    "unique and hidden at once": IX(name="a_1", unique=True, hidden=True), "unique false": IX(name="a_1", unique=False), "dryRun without unique": mod(dryRun=True), "validator a text": mod(validator="x"), "validator with an unknown operator": mod(validator={"$nope": 1}), "validationLevel unknown": mod(validationLevel="x"), "validationAction unknown": mod(validationAction="x"),
    "viewOn for a collection": mod(viewOn="d", pipeline=[]), "expireAfterSeconds of a plain collection": mod(expireAfterSeconds=5), "timeseries of a plain collection": mod(timeseries={"granularity": "hours"}), "cappedMax of a plain collection": mod(cappedMax=5), "unknown option": mod(capped=True), "changeStreamPreAndPostImages a text": mod(changeStreamPreAndPostImages="on"),
}, before=TTL, after=[INDEXES, LIST], setup=SETUP, ok=False)
wrong("collMod")

# ---- validate ----
OPEN = ["ns", "nInvalidDocuments", "nNonCompliantDocuments", "nrecords", "nIndexes", "keysPerIndex", "valid", "repaired", "warnings", "errors", "extraIndexEntries", "missingIndexEntries", "corruptRecords", "ok", "indexDetails.*.valid"]
for title, o in {"plain": {}, "full": {"full": True}, "repair": {"repair": True}, "checkBSONConformance": {"checkBSONConformance": True}, "metadata": {"metadata": True}, "fixMultikey": {"fixMultikey": True}, "full and checkBSONConformance": {"full": True, "checkBSONConformance": True}, "comment": {"comment": "x"}}.items():
    case("validate", title, {"run": {"validate": "c", **o}, "only": [k for k in OPEN if k != "warnings"] if "full" in title else OPEN}, setup=SETUP)  # a full one warns that others are at work
case("validate", "fields of the reply", lambda x: sorted(x.db.command("validate", "c")), setup=SETUP)
case("validate", "documents that break the validator", {"collMod": "c", "validator": {"a": {"$lt": 3}}}, {"run": {"validate": "c"}, "only": ["valid", "nNonCompliantDocuments", "warnings", "ok"]}, setup=SETUP)
case("validate", "an empty collection", {"create": "n"}, {"run": {"validate": "n"}, "only": OPEN})
table("validate", {"that does not exist": {"validate": "nope"}, "a view": {"validate": "v"}, "full and background": {"validate": "c", "full": True, "background": True}, "repair and background": {"validate": "c", "repair": True, "background": True}, "metadata and full": {"validate": "c", "metadata": True, "full": True}, "repair and metadata": {"validate": "c", "repair": True, "metadata": True}},
      before=view, setup=SETUP, ok=False)
table("validate", {f"collection {t}": {"validate": n} for t, n in WRONG_NAMES.items()}, setup=SETUP, ok=False)
case("validate", "option that no command knows", {"run": {"validate": "c", "nope": 1}, "only": OPEN}, setup=SETUP)

# ---- sizes ----
STATS = ["ns", "count", "size", "avgObjSize", "capped", "max", "nindexes", "scaleFactor", "ok", "numOrphanDocs"]
for title, o in {"plain": {}, "scale 1024": {"scale": 1024}, "scale 3": {"scale": 3}, "scale a double": {"scale": 10.9}, "comment": {"comment": "x"}}.items():
    case("collStats", title, {"run": {"collStats": "c", **o}, "only": STATS}, setup=SETUP)
case("collStats", "fields of the reply", lambda x: sorted(k for k in x.db.command("collStats", "c") if k not in ("wiredTiger", "indexDetails")), setup=SETUP)
case("collStats", "index names", lambda x: sorted(x.db.command("collStats", "c")["indexSizes"]), setup=SETUP)
case("collStats", "capped", {"run": {"collStats": "k"}, "only": STATS + ["maxSize"]}, {"run": {"collStats": "k", "scale": 100}, "only": STATS + ["maxSize"]}, setup={"k": {"options": {"capped": True, "size": 8192, "max": 20}, "docs": DOCS}})
case("collStats", "that does not exist", {"run": {"collStats": "nope"}, "ignore": ["indexDetails"]})
case("collStats", "after deletes", {"delete": "c", "deletes": [{"q": {"a": {"$lt": 4}}, "limit": 0}]}, {"run": {"collStats": "c"}, "only": STATS}, setup=SETUP)
table("collStats", {"scale 0": {"collStats": "c", "scale": 0}, "scale below zero": {"collStats": "c", "scale": -1}, "scale a text": {"collStats": "c", "scale": "x"}, "a view": {"collStats": "v"}}, before=view, setup=SETUP, ok=False)
wrong("collStats", skip=("name that starts with a dot", "name with a dollar sign", "name of 300 characters"))
DBS = ["db", "collections", "views", "objects", "avgObjSize", "dataSize", "indexes", "scaleFactor", "ok"]
for title, o in {"plain": {}, "scale 1024": {"scale": 1024}, "scale a double": {"scale": 2.9}, "freeStorage": {"freeStorage": 1}, "comment": {"comment": "x"}}.items():
    case("dbStats", title, {"run": {"dbStats": 1, **o}, "only": DBS}, setup=SETUP)
case("dbStats", "with a view", {"create": "v", "viewOn": "c"}, {"run": {"dbStats": 1}, "only": DBS}, setup=SETUP)
case("dbStats", "fields of the reply", lambda x: [sorted(x.db.command("dbStats")), sorted(x.db.command("dbStats", freeStorage=1))], setup=SETUP)
case("dbStats", "a database that does not exist", {"run": {"dbStats": 1, "$db": "@db_nope"}, "ignore": ["fsUsedSize", "fsTotalSize"]})
table("dbStats", {"scale 0": {"dbStats": 1, "scale": 0}, "scale below zero": {"dbStats": 1, "scale": -5}, "scale a text": {"dbStats": 1, "scale": "x"}, "unknown option": {"dbStats": 1, "x": 1}, "argument a text": {"run": {"dbStats": "c"}, "fails": False, "only": DBS}}, setup=SETUP, ok=False)
SIZE = {"ignore": ["millis"]}
for title, o in {"plain": {}, "estimate": {"estimate": True}, "part by _id": {"keyPattern": {"_id": 1}, "min": {"_id": 10}, "max": {"_id": 20}}, "part by an index": {"keyPattern": {"a": 1}, "min": {"a": 2}, "max": {"a": 4}}, "part without a key": {"min": {"_id": 10}, "max": {"_id": 20}}, "an empty part": {"keyPattern": {"_id": 1}, "min": {"_id": 500}, "max": {"_id": 600}},
                 "maxSize": {"maxSize": 500}, "maxObjects": {"maxObjects": 5}, "part and maxObjects": {"keyPattern": {"_id": 1}, "min": {"_id": 10}, "max": {"_id": 40}, "maxObjects": 5}}.items():
    case("dataSize", title, {"run": {"dataSize": "@db.c", **o}, **SIZE}, setup=SETUP)
case("dataSize", "that does not exist", {"run": {"dataSize": "@db.nope"}, **SIZE})
table("dataSize", {"no database": {"dataSize": "c"}, "only min": {"dataSize": "@db.c", "min": {"_id": 1}}, "key without an index": {"dataSize": "@db.c", "keyPattern": {"zz": 1}, "min": {"zz": 1}, "max": {"zz": 2}}, "min and max of other fields": {"dataSize": "@db.c", "keyPattern": {"_id": 1}, "min": {"a": 1}, "max": {"b": 2}}, "a number": {"dataSize": 1}, "unknown option": {"dataSize": "@db.c", "x": 1},
                   "min a number": {"dataSize": "@db.c", "keyPattern": {"_id": 1}, "min": 1, "max": 5}}, setup=SETUP, ok=False)

# ---- rebuilding and converting ----
for title, cmd in {"plain": {}, "force": {"force": True}, "freeSpaceTargetMB": {"freeSpaceTargetMB": 1}, "comment": {"comment": 1}, "dryRun": {"dryRun": True}}.items():
    case("compact", title, {"run": {"compact": "c", **cmd}, "ignore": ["bytesFreed", "estimatedBytesFreed"]}, {"count": "c"}, setup=SETUP)
table("compact", {"that does not exist": {"compact": "nope"}, "a view": {"compact": "v"}, "freeSpaceTargetMB zero": {"compact": "c", "freeSpaceTargetMB": 0}, "freeSpaceTargetMB a text": {"compact": "c", "freeSpaceTargetMB": "x"}}, before=view, setup=SETUP, ok=False)
wrong("compact")
case("reIndex", "plain", {"run": {"reIndex": "c"}, "sets": ["indexes"]}, INDEXES, {"count": "c", "query": {"a": 1}}, setup=SETUP)
case("reIndex", "after deletes", {"delete": "c", "deletes": [{"q": {"a": 3}, "limit": 0}]}, {"run": {"reIndex": "c"}, "sets": ["indexes"]}, {"run": {"validate": "c"}, "only": ["valid", "keysPerIndex", "nrecords"]}, setup=SETUP)
table("reIndex", {"that does not exist": {"reIndex": "nope"}, "a view": {"reIndex": "v"}}, before=view, setup=SETUP, ok=False)
wrong("reIndex", ignored=True)
case("reIndex", "is refused in a replica set", no({"reIndex": "c"}), setup=SETUP, on="replset")
CAPPED = [LIST, {"run": {"find": "c", "projection": {"s": 0}}, "all": True}, INDEXES]
table("convertToCapped", {"large enough": {"convertToCapped": "c", "size": 1000000}, "too small for all": {"convertToCapped": "c", "size": 800}, "size a double": {"convertToCapped": "c", "size": 100000.5}, "again to another size": [{"convertToCapped": "c", "size": 100000}, {"convertToCapped": "c", "size": 4096}], "comment": {"convertToCapped": "c", "size": 100000, "comment": 1}}, after=CAPPED, setup=SETUP)
case("convertToCapped", "then inserts push the oldest out", {"convertToCapped": "c", "size": 1000}, {"insert": "c", "documents": [{"_id": i, "s": "y" * 100} for i in range(100, 130)]}, {"run": {"find": "c", "projection": {"_id": 1}}, "all": True}, setup=SETUP)
case("convertToCapped", "a clustered collection", {"create": "k", "clusteredIndex": {"key": {"_id": 1}, "unique": True}}, {"insert": "k", "documents": [{"_id": 1}]}, {"convertToCapped": "k", "size": 100000}, {"listIndexes": "k"}, {"run": {"find": "k"}, "all": True})
table("convertToCapped", {"that does not exist": {"convertToCapped": "nope", "size": 4096}, "no size": {"convertToCapped": "c"}, "size 0": {"convertToCapped": "c", "size": 0}, "size below zero": {"convertToCapped": "c", "size": -1}, "size a text": {"convertToCapped": "c", "size": "x"}, "a view": {"convertToCapped": "v", "size": 4096}}, before=view, after=[LIST], setup=SETUP, ok=False)
wrong("convertToCapped", ignored=True, size=4096)
clone = lambda a, b, **o: {"cloneCollectionAsCapped": a, "toCollection": b, **o}
table("cloneCollectionAsCapped", {"large enough": clone("c", "n", size=1000000), "too small for all": clone("c", "n", size=800), "comment": clone("c", "n", size=10000, comment=1)}, after=[LIST, {"run": {"find": "n", "projection": {"s": 0}}, "all": True}, {"listIndexes": "n"}], setup=SETUP)
table("cloneCollectionAsCapped", {"that does not exist": clone("nope", "n", size=4096), "no size": clone("c", "n"), "size 0": clone("c", "n", size=0), "no target": {"cloneCollectionAsCapped": "c", "size": 4096}, "target exists": clone("c", "d", size=4096), "onto itself": clone("c", "c", size=4096), "target empty": clone("c", "", size=4096), "target a number": clone("c", 5, size=4096),
                                  "target a system collection": clone("c", "system.nope", size=4096), "a view": clone("v", "n", size=4096)}, before=view, after=[LIST], setup={**SETUP, "d": [{"_id": 1}]}, ok=False)

# ---- dbHash, filemd5 ----
HASH = {"ignore": ["host", "timeMillis", "uuids"]}
TWO = {"a": [{"_id": i, "v": i * 1.5} for i in range(20)], "b": [{"_id": Int64(1), "d": Timestamp(5, 6)}, {"_id": "x", "b": Binary(b"abc")}]}
for title, o in {"all": {}, "one collection": {"collections": ["a"]}, "a list": {"collections": ["b", "a"]}, "one that does not exist": {"collections": ["zz"]}, "an empty list": {"collections": []}, "comment": {"comment": "x"}}.items():
    case("dbHash", title, {"run": {"dbHash": 1, **o}, **HASH}, setup=TWO)
case("dbHash", "after a change", {"run": {"dbHash": 1}, **HASH}, {"update": "a", "updates": [{"q": {"_id": 3}, "u": {"$set": {"v": 9}}}]}, {"run": {"dbHash": 1}, **HASH}, {"update": "a", "updates": [{"q": {"_id": 3}, "u": {"$set": {"v": 4.5}}}]}, {"run": {"dbHash": 1}, **HASH}, setup=TWO)
case("dbHash", "a capped and an empty collection", {"create": "e"}, {"run": {"dbHash": 1}, **HASH}, setup={**TWO, "k": {"options": {"capped": True, "size": 4096}, "docs": DOCS[:5]}})
case("dbHash", "a database that does not exist", {"run": {"dbHash": 1, "$db": "@db_nope"}, **HASH})
table("dbHash", {"collections a text": taken({"dbHash": 1, "collections": "a"}), "a number in the list": {"dbHash": 1, "collections": [1]}, "unknown option": taken({"dbHash": 1, "x": 1}), "skipTempCollections a text": taken({"dbHash": 1, "skipTempCollections": "x"})}, setup=TWO, ok=False, **HASH)
ID1 = ObjectId(b"abcdefghijkl")
CHUNKS = {"fs.chunks": {"docs": [{"_id": i, "files_id": ID1, "n": i, "data": Binary(bytes([i]) * 1000)} for i in range(5)], "indexes": [{"key": {"files_id": 1, "n": 1}, "name": "files_id_1_n_1"}]}}
case("filemd5", "five pieces", {"filemd5": ID1, "root": "fs"}, setup=CHUNKS)
case("filemd5", "without root", {"filemd5": ID1}, setup=CHUNKS)
case("filemd5", "a file that does not exist", {"filemd5": 5, "root": "fs"}, setup=CHUNKS)
case("filemd5", "no such root", {"filemd5": ID1, "root": "other"}, setup=CHUNKS)
case("filemd5", "a piece is missing", {"delete": "fs.chunks", "deletes": [{"q": {"n": 2}, "limit": 1}]}, no({"filemd5": ID1, "root": "fs"}), setup=CHUNKS)
case("filemd5", "partialOk and md5state", {"run": {"filemd5": ID1, "root": "fs", "partialOk": True}, "ignore": ["md5state"]}, setup=CHUNKS)
case("filemd5", "data that is no binary", {"insert": "fs.chunks", "documents": [{"_id": 9, "files_id": 7, "n": 0, "data": "text"}]}, no({"filemd5": 7, "root": "fs"}), setup=CHUNKS)
case("filemd5", "without the index", no({"filemd5": 1, "root": "x"}), setup={"x.chunks": [{"_id": 1, "files_id": 1, "n": 0, "data": Binary(b"a")}]})

# ---- checks of the catalog and between members ----
STRICT = {"version": "1", "strict": True}
case("validateDBMetadata", "a clean database", {"run": {"validateDBMetadata": 1, "apiParameters": STRICT, "db": "@db"}}, setup=SETUP)
case("validateDBMetadata", "a validator outside the stable API", {"create": "k", "capped": True, "size": 4096, "validator": {"$expr": {"$toHashedIndexKey": "$a"}}}, {"run": {"validateDBMetadata": 1, "apiParameters": STRICT, "db": "@db"}}, setup=SETUP)
case("validateDBMetadata", "a sparse index", {"run": {"validateDBMetadata": 1, "apiParameters": {**STRICT, "deprecationErrors": True}, "db": "@db", "collection": "c"}}, setup=SETUP)
case("validateDBMetadata", "one collection", {"run": {"validateDBMetadata": 1, "apiParameters": STRICT, "db": "@db", "collections": ["c"]}, "fails": True}, {"run": {"validateDBMetadata": 1, "apiParameters": STRICT, "db": "@db", "collection": "nope"}}, setup=SETUP)
table("validateDBMetadata", {"no apiParameters": {"validateDBMetadata": 1}, "apiParameters empty": {"validateDBMetadata": 1, "apiParameters": {}}, "version unknown": taken({"validateDBMetadata": 1, "apiParameters": {"version": "2"}}), "unknown option": {"validateDBMetadata": 1, "apiParameters": STRICT, "x": 1}, "db that does not exist": taken({"validateDBMetadata": 1, "apiParameters": STRICT, "db": "@db_nope"})}, setup=SETUP, ok=False)
RS = {"setup": SETUP, "on": "replset"}
case("dbCheck", "one collection", {"dbCheck": "c"}, {"dbCheck": 1}, {"dbCheck": "c", "maxDocsPerBatch": 10, "validateMode": "dataConsistency"}, {"dbCheck": "c", "start": {"_id": 1}, "end": {"_id": 10}}, {"dbCheck": "c", "validateMode": "extraIndexKeysCheck", "secondaryIndex": "a_1"}, **RS)
table("dbCheck", {"that does not exist": {"dbCheck": "nope"}, "validateMode unknown": {"dbCheck": "c", "validateMode": "x"}, "secondaryIndex without its mode": {"dbCheck": "c", "secondaryIndex": "a_1"}, "mode without secondaryIndex": {"dbCheck": "c", "validateMode": "extraIndexKeysCheck"}, "unknown option": {"dbCheck": "c", "x": 1}, "name a list": {"dbCheck": ["c"]}, "maxDocsPerBatch a text": {"dbCheck": "c", "maxDocsPerBatch": "x"}}, ok=False, **RS)
case("dbCheck", "without a replica set", {"dbCheck": "c"}, setup=SETUP)
