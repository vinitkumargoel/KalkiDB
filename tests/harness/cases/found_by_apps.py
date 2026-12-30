"""Errors, validation and rights: what differed when ten applications of some size ran on both servers. Each table covers the whole rule
behind a difference, not only the case an application met."""
from bson import Int64
from bson.decimal128 import Decimal128
from bson.max_key import MaxKey
from bson.min_key import MinKey
from cases._make import agg, modules, no
from lib import Ref

LISTS, area = modules()
check, _ = area("Collection types, validation and collation")
write, _ = area("Reading and writing")
operator, _ = area("Update operators")
_, stages = area("Aggregation stages")
_, exprs = area("Expression operators")
_, accs = area("Accumulators")
role, roles = area("Users and security", on="auth")
large, _ = area("Large features and tools", on="replset")


def ins(*docs):
    return {"insert": "c", "documents": list(docs), "ordered": False}


def said(cmd):
    """A refusal whose text counts too."""
    return no(cmd, message=True)


# ---------------------------------------------------------------- what errInfo tells of a document that a validator refuses

VALUES = ["abc", 5, 5.5, None, [1, 1], {"p": 1}, True]
RULES = {
    "pattern": {"pattern": "^z"}, "maxLength": {"maxLength": 1}, "minLength": {"minLength": 9}, "multipleOf": {"multipleOf": 7}, "maximum": {"maximum": 1},
    "minimum": {"minimum": 999}, "minItems": {"minItems": 9}, "maxItems": {"maxItems": 0}, "uniqueItems": {"uniqueItems": True},
    "items": {"items": {"bsonType": "date"}}, "items as a list": {"items": [{"bsonType": "date"}]}, "additionalItems": {"items": [{}], "additionalItems": False},
    "required": {"required": ["q"]}, "properties": {"properties": {"p": {"bsonType": "date"}}}, "patternProperties": {"patternProperties": {"p": {"bsonType": "date"}}},
    "additionalProperties": {"additionalProperties": False}, "minProperties": {"minProperties": 9}, "maxProperties": {"maxProperties": 0},
    "dependencies": {"dependencies": {"p": ["q"]}}, "a schema as a dependency": {"dependencies": {"p": {"required": ["q"]}}}, "enum": {"enum": [4]}, "not": {"not": {}},
    "allOf": {"allOf": [{"minLength": 9}]},
}
TYPES = [{"bsonType": t} for t in ("string", "number", "array", "object", "date", ["string"], ["number"], ["string", "date"], ["object", "double"], ["null", "double"], ["int", "long"])]
TYPES += [{"type": t} for t in ("string", "object", ["number"], ["array", "null"])]


def refused_by(name, schemas, docs):
    """Every document against every schema."""
    steps = [{"create": "c"}]
    for s in schemas:
        steps += [{"collMod": "c", "validator": s}, {**ins(*docs), "comment": 1}, {"delete": "c", "deletes": [{"q": {}, "limit": 0}]}]
    check("Validator with $jsonSchema" if "$jsonSchema" in str(schemas) else "Validator with query operators", name, *[{"run": s, "fails": "maybe"} for s in steps])


for name, rule in RULES.items():
    refused_by(f"a type and {name}", [{"$jsonSchema": {"properties": {"a": {**t, **rule}}}} for t in TYPES], [{"_id": i, "a": v} for i, v in enumerate(VALUES)])

ARRAYS = [[], [7], [7, "x"], [{"b": 1}, {"b": [2, "s"]}], [[1, 2], [3]], [{}, {"b": 5}], [5, {"b": 5}], [{"0": 7}, {}], [{}, {"0": 7}], {"b": [1, {"c": 2}]}, {"0": 3}, 9, None]
OPS = {"$eq": 100, "$gt": 100, "$in": [100, 101], "$size": 9, "$all": [100], "$elemMatch": {"$gt": 100}, "$regex": "^q", "$type": "date", "$mod": [50, 1], "$exists": False, "$ne": 7, "$nin": [7, 5]}
for op, arg in OPS.items():
    refused_by(f"values considered by {op}", [{path: {op: arg}} for path in ("a", "a.b", "a.0", "a.0.b", "a.b.c", "a.b.0")], [{"_id": i, "a": v} for i, v in enumerate(ARRAYS)] + [{"_id": 99}])

TITLED = {"$jsonSchema": {"title": "T", "description": "D", "required": ["z"]}}
refused_by("where the title of a schema stands", [
    TITLED, {"$and": [TITLED]}, {"$and": [TITLED, {"q": 3}]}, {"$and": [{"q": 3}, TITLED]}, {"$or": [TITLED, {"q": 3}]}, {"$nor": [{"$jsonSchema": {"title": "T"}}]}, {"$or": [{"$and": [TITLED]}, {"q": 3}]},
    {"$and": [{"$jsonSchema": {"title": "T"}}, {"q": 3}]}, {"$and": [{"$and": [TITLED, {"q": 1}]}, {"r": 1}]}, {"q": 3, **TITLED},
    {"$jsonSchema": {"title": "T", "properties": {"a": {"title": "A", "description": "of a", "bsonType": "date"}}}}, {"$jsonSchema": {"allOf": [{"title": "X", "required": ["y"]}, {"required": ["z"]}]}},
], [{"_id": 1, "a": 1}, {"_id": 2, "q": 3}])
refused_by("multipleOf with very large decimals", [{"$jsonSchema": {"properties": {"a": {"multipleOf": m}}}} for m in (Decimal128("0.01"), Decimal128("1E+6000"), 7, Decimal128("9.999999999999999999999999999999999E+6144"))],
           [{"_id": i, "a": Decimal128(v)} for i, v in enumerate(("1E+6111", "9.999999999999999999999999999999999E+6144", "1E+400", "1.005", "Infinity", "NaN", "0E-6176"))])
FAILING = {"$expr": {"$gt": [{"$divide": [1, "$zero"]}, 0]}}
refused_by("an expression that cannot be worked out", [FAILING, {"$and": [FAILING, {"a": 1}]}, {"$and": [{"a": 1}, FAILING]}, {"$or": [FAILING, {"a": 1}]}, {"$nor": [FAILING]}, {"$or": [{"a": 1}, FAILING]},
           {"$expr": {"$or": [{"$toInt": "$a"}, True]}}, {"$expr": {"$and": [{"$toInt": "$a"}, False]}}, {"$expr": {"$gt": [{"$add": ["$a", 1]}, 0]}}],
           [{"_id": 1, "a": 1, "zero": 0}, {"_id": 2, "a": "x", "zero": 0}, {"_id": 3, "a": 1, "zero": 1}, {"_id": 4}])

JOINED = {
    "anyOf": {"anyOf": [{"bsonType": "string"}, {"maximum": 1}]}, "anyOf of a type": {"anyOf": [{"bsonType": "string", "title": "U"}], "title": "T"}, "oneOf": {"oneOf": [{"maximum": 3}, {"maximum": 1}]},
    "oneOf of a type": {"oneOf": [{"bsonType": "string"}]}, "allOf": {"allOf": [{"bsonType": "string"}, {"maximum": 1}]}, "not a type": {"not": {"bsonType": "string"}}, "not a maximum": {"not": {"maximum": 3}},
    "not anything": {"not": {}}, "not more properties": {"not": {"additionalProperties": False}}, "anyOf within anyOf": {"anyOf": [{"anyOf": [{"bsonType": "string"}]}]}, "enum": {"enum": [1]},
}
for name, rule in JOINED.items():
    refused_by(f"a required property that is missing and has {name}", [{"$jsonSchema": s} for t in ({}, {"bsonType": "long"}, {"bsonType": ["object", "date"]}) for s in (
        {"required": ["z", "a"], "properties": {"a": {**t, **rule}}}, {"required": ["z"], "properties": {"a": {**t, **rule}}},
        {"required": ["a"], "properties": {"a": {**t, **rule}, "_id": {}}, "additionalProperties": False})], [{"_id": 1}, {"_id": 2, "b": 1}, {"_id": 3, "a": None}, {"_id": 4, "a": 7}])
refused_by("limits that are exclusive or say that they are not", [{"$jsonSchema": {"properties": {"a": {k: 5, x: f}}}} for k, x in (("maximum", "exclusiveMaximum"), ("minimum", "exclusiveMinimum")) for f in (True, False)],
           [{"_id": i, "a": v} for i, v in enumerate((1, 5, 9, 5.0))])

# ---------------------------------------------------------------- the first error of an update with several

S = "str"
BOTH = {
    "two fields, the later operator first": ({"z": S, "a": S}, {"$inc": {"z": 1}, "$push": {"a": 1}}),
    "two fields, the earlier operator first": ({"z": S, "a": S}, {"$push": {"a": 1}, "$inc": {"z": 1}}),
    "a path that cannot be made and a type": ({"z": S, "a": 5}, {"$set": {"a.b": 1}, "$inc": {"z": 1}}),
    "the _id and a type": ({"z": S}, {"$set": {"_id": 2}, "$inc": {"z": 1}}),
    "the _id and a field before it": ({"A": S}, {"$set": {"_id": 2}, "$inc": {"A": 1}}),
    "fields of one document": ({"m": {"z": S, "a": S}}, {"$inc": {"m.a": 1}, "$push": {"m.z": 1}}),
    "fields of an array's item": ({"m": [{"z": S, "a": S}]}, {"$inc": {"m.0.a": 1}, "$push": {"m.0.z": 1}}),
    "fields of all items": ({"m": [{"z": S, "a": 1}, {"z": S, "a": S}]}, {"$inc": {"m.$[].a": 1}, "$push": {"m.$[].z": 1}}),
    "a rename out of an array and a type before": ({"z": S, "arr": [{"x": 1}], "a": S}, {"$rename": {"arr.x": "q"}, "$inc": {"a": 1}}),
    "a rename out of an array and a type after": ({"z": S, "arr": [{"x": 1}], "a": S}, {"$rename": {"arr.x": "q"}, "$inc": {"z": 1}}),
    "two renames": ({"arr": [{"x": 1}], "b": [{"x": 1}]}, {"$rename": {"arr.x": "q", "b.x": "c"}}),
    "a rename into an array": ({"g": 1, "arr": [{"x": 1}], "b": S}, {"$rename": {"g": "arr.x"}, "$inc": {"b": 1}}),
    "a rename to _id": ({"g": 1, "z": S}, {"$rename": {"g": "_id"}, "$inc": {"z": 1}}),
    "a renamed _id and a path that cannot be made": ({"a": 1}, {"$rename": {"_id": "a.b"}}), "a renamed _id and a type before": ({"a": S}, {"$rename": {"_id": "q"}, "$inc": {"a": 1}}),
    "a renamed _id and a type after": ({"z": S}, {"$rename": {"_id": "q"}, "$inc": {"z": 1}}), "a wrong name and a type": ({"z": S, "b": 1}, {"$inc": {"z": 1}, "$set": {"zz.$q": 1}}),
}
for name, (doc, change) in BOTH.items():
    for upsert in (False, True):
        write("update", f"{name}{', upsert' if upsert else ''}", {"run": {"update": "c", "updates": [{"q": {"_id": 1}, "u": change, "upsert": upsert}]}, "fails": "maybe", "message": True}, setup={"c": [{"_id": 1, **doc}]})
RENAMES = {
    "conflict with all items": {"$set": {"a.$[]": 1}, "$rename": {"a.$[]": "b"}}, "conflict below all items": {"$set": {"a.$[].b": 1}, "$rename": {"a.$[].b": "c"}},
    "conflict above all items": {"$set": {"a": 1}, "$rename": {"a.$[].b": "c"}}, "no conflict with all items": {"$set": {"c": 1}, "$rename": {"a.$[].b": "d"}},
    "all items as the new name": {"$rename": {"x": "b.$[].c"}}, "a filtered item as the new name": {"$rename": {"x": "b.$[z].c"}}, "a positional new name": {"$rename": {"x": "b.$.c.$"}},
    "conflict and no text": {"$set": {"x": 1}, "$rename": {"x": 5}}, "conflict and its own child": {"$set": {"x": 1}, "$rename": {"x": "x.y"}},
    "no conflict and itself": {"$set": {"y": 1}, "$rename": {"x": "x"}}, "conflict and an empty part": {"$set": {"x": 1}, "$rename": {"x": "a..b"}},
    "conflict and an empty name": {"$set": {"x": 1}, "$rename": {"x": ""}},
}
for name, change in RENAMES.items():
    operator("$rename", name, said({"update": "c", "updates": [{"q": {}, "u": change}]}), setup={"c": [{"_id": 1, "a": [{"b": 1}], "x": 1}]})

PLACES = {
    "the item by its number too": {"$set": {"m.0": 1, "m.$": 2}}, "a field of it by its number too": {"$set": {"m.0.x": 1}, "$inc": {"m.$.x": 2}}, "another field of it": {"$set": {"m.$.x": 1, "m.0.y": 2}},
    "a rename out of it": {"$rename": {"m.0": "q"}, "$set": {"m.$.x": 3}}, "a rename into it": {"$rename": {"n": "m.0"}, "$set": {"m.$.x": 3}}, "a rename of nothing into it": {"$rename": {"none": "m.0"}, "$set": {"m.$.x": 3}},
    "a rename of nothing": {"$rename": {"none": "w"}, "$set": {"m.$.x": 3}, "$inc": {"b": 1}}, "for inserts only": {"$setOnInsert": {"m.$": 1}, "$set": {"m.0": 1}}, "a type before": {"$set": {"m.$.x": 1}, "$inc": {"b": 1}},
    "a type after": {"$set": {"m.$.x": 1}, "$inc": {"z": 1}}, "the _id": {"$set": {"m.$.x": 1, "_id": 7}}, "a conflict and a path before": {"$set": {"m.0": 1, "m.$": 2, "b.c": 1}},
}
for name, change in PLACES.items():
    operator("$ (positional)", f"and {name}", *[{"run": {"update": "c", "updates": [{"q": q, "u": change, "upsert": up}]}, "fails": "maybe", "message": True} for q in ({"m.x": 1}, {"m.x": 2}, {"_id": 1}) for up in (False, True)],
             setup={"c": [{"_id": 1, "m": [{"x": 1}, {"x": 2}], "b": S, "z": S, "n": 5}]})

# ---------------------------------------------------------------- errors that a later stage would hide

WRONG = {"c": [{"_id": 1, "k": 1, "px": 10, "a": 5}, {"_id": 2, "k": 1, "px": "n/a", "a": "x"}, {"_id": 3, "k": 2, "px": 4}]}
PRICE = {"$multiply": ["$px", 2]}   # MongoDB's newer engine works this out, and only where it is read; $toInt it leaves to the older one
for text, bad in {"price": PRICE, "number": {"$toInt": "$a"}}.items():
    ONES = {
        "$project": [{"$project": {"v": bad}}], "$project with the key": [{"$project": {"v": bad, "k": 1}}], "$project without _id": [{"$project": {"v": bad, "_id": 0}}], "$set": [{"$set": {"v": bad}}],
        "$set and $unset": [{"$set": {"v": bad}}, {"$unset": "v"}], "$replaceWith": [{"$replaceWith": {"v": bad, "k": "$k"}}], "$set and $project": [{"$set": {"v": bad}}, {"$project": {"k": 1}}],
        "two $project": [{"$project": {"v": bad}}, {"$project": {"w": "$v"}}], "$match and $project": [{"$match": {"_id": {"$gt": 0}}}, {"$project": {"v": bad}}],
        "$project and $limit": [{"$project": {"v": bad}}, {"$limit": 3}], "$project and $sort": [{"$project": {"v": bad}}, {"$sort": {"k": 1}}], "$match": [{"$match": {"$expr": {"$gt": [bad, 1]}}}],
    }
    ENDS = {
        "count": {"$count": "n"}, "one group": {"$group": {"_id": None, "n": {"$sum": 1}}}, "groups": {"$group": {"_id": "$k", "n": {"$sum": 1}}}, "groups by _id": {"$group": {"_id": "$_id"}},
        "groups by nothing there": {"$group": {"_id": "$w"}}, "a field of one group": {"$group": {"_id": None, "x": {"$max": "$k"}}}, "projection": {"$project": {"k": 1}},
    }
    for name, first in ONES.items():
        stages("$group", {f"a wrong {text} in {name}, then a {end}": {"run": agg(*first, last), "fails": "maybe", "unordered": True} for end, last in ENDS.items()}, setup=WRONG)
stages("$count", {"after a stage that cannot fail": agg({"$set": {"v": {"$concat": ["a", "b"]}}}, {"$project": {"w": "$v"}}, {"$count": "n"})}, setup=WRONG)
for op in ("$first", "$last", "$min", "$push", "$sum"):
    accs(op, {f"a value that cannot be worked out{', sorted' if by else ''}": agg(*by, {"$group": {"_id": None, "o": {op: PRICE}}}) for by in ([], [{"$sort": {"_id": 1}}])}, ok=False, setup=WRONG)
accs("$firstN", {"a value that cannot be worked out": agg({"$sort": {"_id": 1}}, {"$group": {"_id": None, "o": {"$firstN": {"input": PRICE, "n": 1}}}})}, ok=False, setup=WRONG)

# a part that is never needed is not worked out, but a constant one is, before anything runs
CONST = {"a period of no days": {"$dateTrunc": {"date": "$t", "unit": "day", "binSize": 0}}, "a division by zero": {"$divide": [1, 0]}, "a number that is none": {"$toInt": "x"}}
HIDDEN = {
    "$or": lambda e: {"$or": [1, e]}, "$or and a hash": lambda e: {"$or": [1, {"$toHashedIndexKey": e}]}, "$or of a field": lambda e: {"$or": ["$one", e]}, "$and": lambda e: {"$and": [0, e]},
    "$cond": lambda e: {"$cond": [True, 1, e]}, "$ifNull": lambda e: {"$ifNull": [1, e]}, "$switch": lambda e: {"$switch": {"branches": [{"case": "$one", "then": 1}], "default": e}}, "itself": lambda e: e,
}
for name, e in CONST.items():
    exprs("$toHashedIndexKey", {f"{name} within {w}": {"run": agg({"$project": {"v": f(e)}}), "fails": "maybe"} for w, f in HIDDEN.items()}, setup={"c": [{"_id": 1, "one": 1}]})

# ---------------------------------------------------------------- what $meta gives where no collection is read

METAS = ("textScore", "score", "scoreDetails", "geoNearDistance", "geoNearPoint", "sortKey", "searchScore", "vectorSearchScore")
for m in METAS:
    v, docs = {"$meta": m}, {"$documents": [{"a": 1}]}
    exprs("$meta", {f"{m} {where}": {"run": cmd, "fails": "maybe"} for where, cmd in {
        "in an update": {"update": "c", "updates": [{"q": {}, "u": [{"$set": {"q": 1}}, {"$set": {"s": {"$ifNull": [v, 0]}, "l": [v]}}]}]},
        "in findAndModify": {"findAndModify": "c", "query": {}, "update": [{"$set": {"s": v}}], "new": True},
        "in $merge": agg({"$merge": {"into": "c", "whenMatched": [{"$set": {"s": {"$ifNull": [v, 4]}}}]}}),
        "after $documents": agg(docs, {"$set": {"s": v}}, on=1), "in a $group after $documents": agg(docs, {"$group": {"_id": v}}, {"$set": {"s": v}}, on=1),
        "in a $match after $documents": agg(docs, {"$match": {"$expr": {"$ne": [v, 5]}}}, on=1), "in a $facet after $documents": agg(docs, {"$facet": {"a": [{"$set": {"s": v}}]}}, on=1),
        "in a $lookup of $documents": agg({"$lookup": {"pipeline": [docs, {"$set": {"s": v}}], "as": "x"}}), "in a $lookup after $documents": agg(docs, {"$lookup": {"from": "c", "pipeline": [{"$set": {"s": v}}], "as": "x"}}, on=1),
        "in $set": agg({"$set": {"s": v}}), "in $project": agg({"$project": {"s": v}}), "in $group": agg({"$group": {"_id": v}}), "in $sort": agg({"$sort": {"s": v}}), "in $sort after $documents": agg(docs, {"$sort": {"s": v}}, on=1),
        "in $expr of a find": {"find": "c", "filter": {"$expr": {"$ne": [v, 5]}}},
    }.items()}, setup={"c": [{"_id": 0, "k": 1}]})
for kind, key in (("MinKey", MinKey()), ("MaxKey", MaxKey())):
    exprs("$function", {f"{name} of a {kind}": agg({"$project": {"v": {"$function": {"body": f"function(a) {{ return {body}; }}", "args": ["$a"], "lang": "js"}}}})
                        for name, body in {"length": "a.length", "name": "a.name", "type": "typeof a", "text": "String(a)"}.items()}, setup={"c": [{"_id": 0, "a": key}]})

# ---------------------------------------------------------------- roles and users

FIND = [{"resource": {"db": "@db", "collection": ""}, "actions": ["find"]}]
ROLE = {"createRole": "have", "privileges": FIND, "roles": []}
roles("createRole", {
    "one that is there": ROLE, "one that is there, with a role that is not": {**ROLE, "roles": ["nope"]}, "with a role that is not there": {"createRole": "r", "privileges": [], "roles": ["nope"]},
    "with a role of another database": {"createRole": "r", "privileges": [], "roles": [{"role": "nope", "db": "admin"}]}, "with itself": {"createRole": "r", "privileges": [], "roles": ["r"]},
}, before=lambda s: [ROLE], message=True, fails="maybe")
roles("dropRole", {"one that is not there": {"dropRole": "nope"}, "a built-in one": {"dropRole": "read"}}, ok=False, message=True)
roles("updateRole", {"one that is not there": {"updateRole": "nope", "roles": []}, "to a role that is not there": [ROLE, {"updateRole": "have", "roles": ["nope"]}], "to itself": [ROLE, {"updateRole": "have", "roles": ["have"]}]}, message=True, fails="maybe")
roles("grantRolesToRole", {
    "one that is not there": [ROLE, {"grantRolesToRole": "have", "roles": ["nope"]}], "to a role that is not there": {"grantRolesToRole": "nope", "roles": ["read"]}, "neither is there": {"grantRolesToRole": "nope", "roles": ["nope2"]},
    "itself": [ROLE, {"grantRolesToRole": "have", "roles": ["have"]}],
    "in a circle": [ROLE, {"createRole": "up", "privileges": [], "roles": ["have"]}, {"grantRolesToRole": "have", "roles": ["up"]}],
}, message=True, fails="maybe")
roles("revokeRolesFromRole", {"from one that is not there": {"revokeRolesFromRole": "nope", "roles": ["read"]}}, ok=False, message=True)
role("updateUser", "a role that is not there", {"createUser": "u", "pwd": "p", "roles": []}, said({"updateUser": "u", "roles": ["nope"]}), said({"grantRolesToUser": "u", "roles": ["nope"]}))
role("createUser", "a role that is not there", said({"createUser": "u", "pwd": "p", "roles": ["nope"]}))

# a private collection is not told apart from one that is not there: tests/bugs/private_names.py asks with every command
READER = {"createUser": "u", "pwd": "p", "roles": [{"role": "low", "db": "@db"}]}
LOW = {"createRole": "low", "privileges": [{"resource": {"db": "@db", "collection": "open"}, "actions": ["find"]}], "roles": []}
for name in ("hidden", "nothing"):
    role("Custom roles", f"a view without rights, {name}", {"create": "hidden", "viewOn": "secret", "pipeline": [{"$match": {"x": 1}}], "collation": {"locale": "fr"}}, LOW, READER,
         *[{**no(c), "client": "u", "user": ("u", "p", "@db")} for c in (agg(on=name), agg(on=name, collation={"locale": "en"}), {"find": name, "collation": {"locale": "en"}}, {"count": name}, agg({"$lookup": {"from": name, "pipeline": [], "as": "x"}}, on="open"))])

# ---------------------------------------------------------------- transactions, time limits and the texts of writes

SESSION = {"run": {"startSession": 1}, "as": "s", "client": "s", "ignore": ["id"]}
PAIR = {"c": {"docs": [{"_id": 1, "a": 1}, {"_id": 2, "a": 2}], "indexes": [{"key": {"a": 1}, "name": "a_1", "unique": True}]}}


def inside(cmd, n=1, **more):
    return {"run": {**cmd, "lsid": Ref("s.id"), "txnNumber": Int64(n), "startTransaction": True, "autocommit": False}, "client": "s", **more}


DOUBLE = {
    "insert": {"insert": "c", "documents": [{"_id": 9, "a": 1}]}, "update": {"update": "c", "updates": [{"q": {"_id": 2}, "u": {"$set": {"a": 1}}}]},
    "upsert": {"update": "c", "updates": [{"q": {"_id": 9}, "u": {"$set": {"a": 1}}, "upsert": True}]}, "replacing upsert": {"update": "c", "updates": [{"q": {"_id": 9}, "u": {"a": 1}, "upsert": True}]},
    "upsert by a pipeline": {"update": "c", "updates": [{"q": {"_id": 9}, "u": [{"$set": {"a": 1}}], "upsert": True}]},
    "findAndModify": {"findAndModify": "c", "query": {"_id": 2}, "update": {"$set": {"a": 1}}}, "upserting findAndModify": {"findAndModify": "c", "query": {"_id": 9}, "update": {"$set": {"a": 1}}, "upsert": True},
}
for name, cmd in DOUBLE.items():
    large("Transactions", f"the text of a duplicate key, {name}", said(cmd), SESSION, inside(cmd, fails=True, message=True), setup=PAIR)
SERIES = {"c": {"options": {"timeseries": {"timeField": "t", "metaField": "m"}}, "docs": []}}
ONE = {"update": "c", "updates": [{"q": {"m": 1}, "u": {"$set": {"m": 2}}}]}
large("Transactions", "a time series does not take an update of one document", SESSION, said(ONE), {**said({**ONE, "lsid": Ref("s.id"), "txnNumber": Int64(1)}), "client": "s"}, inside(ONE, 2, fails=True, message=True), setup=SERIES)
SLOW = {"$where": "sleep(20); return true"}
large("maxTimeMS", "a write that ran out of time halfway says that nobody waited for what it has written",
      *[{"run": {"update": "c", "updates": [{"q": {"_id": 1}, "u": {"$inc": {"b": 1}}}, {"q": SLOW, "u": {"$set": {"z": 1}}, "multi": True}], "maxTimeMS": 150, **more}, "fails": True} for more in ({}, {"writeConcern": {"w": "majority"}}, {"writeConcern": {"w": 1}})],
      no({"delete": "c", "deletes": [{"q": {"$where": "sleep(20); return false"}, "limit": 0}], "maxTimeMS": 100}), setup={"c": [{"_id": i, "a": i} for i in range(50)]}, state=False)
large("Transactions", "in $currentOp, with its times", SESSION,
      *[s for n, level in enumerate((None, "local", "majority", "snapshot"), 1) for s in (
          inside({"find": "c", **({"readConcern": {"level": level}} if level else {})}, n),
          {"run": agg({"$currentOp": {"idleSessions": True}}, {"$match": {"$expr": {"$eq": ["$lsid.id", Ref("s.id.id")]}, "transaction": {"$exists": True}}}, {"$project": {
              "parameters": "$transaction.parameters", "reads": {"$gt": ["$transaction.readTimestamp", {"$literal": None}]}, "names": {"$map": {"input": {"$objectToArray": "$transaction"}, "in": "$$this.k"}},
              "sum": {"$eq": ["$transaction.timeOpenMicros", {"$add": ["$transaction.timeActiveMicros", "$transaction.timeInactiveMicros"]}]},
              "life": {"$subtract": [{"$toDate": "$transaction.expiryTime"}, {"$toDate": "$transaction.startWallClockTime"}]}}}, on=1) | {"$db": "admin"}})],
      setup={"c": [{"_id": 1}]})


def index_errors(x):
    """The text of an index build that fails: it begins with a number of the build and of the collection."""
    import re
    out = []
    for docs, spec in (([{"a": 1}, {"a": 1}], {"key": {"a": 1}, "unique": True}), ([{"a": [1], "b": [1]}], {"key": {"a": 1, "b": 1}}), ([{"a": "x"}], {"key": {"a": "2dsphere"}}), ([{"a": [1]}], {"key": {"a": "hashed"}})):
        x.db.i.drop(); x.db.i.insert_many(docs)
        r = x.db.command("createIndexes", "i", indexes=[{"name": "i", **spec}], check=False)
        text = re.sub(r"[0-9a-f]{8}(-[0-9a-f]{4}){3}-[0-9a-f]{12}", "UUID", r["errmsg"])
        # MongoDB adds how far its scan of the collection got, and one of these names an _id
        out.append([r["code"], re.sub(r"ObjectId\('\w+'\)", "ID", re.sub(r"collection scan stopped\..*?:: caused by :: ", "", text))])
    return ["refused", *out]


CASES = [c for list in LISTS for c in list]
CASES.append({"area": "Other commands", "feature": "createIndexes", "name": "the text of a build that fails", "call": index_errors, "state": False})
