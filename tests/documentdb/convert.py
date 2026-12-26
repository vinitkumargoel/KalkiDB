#!/usr/bin/env python3
"""Turns what record.py wrote down into commands. usage: convert.py RECORDED_DIR OUT_DIR
Each line of a result is [database, command in extended JSON], "begin" or "rollback"."""
import glob, json, os, re, sys
import bson
from bson import json_util
from bson.codec_options import CodecOptions, DatetimeConversion
from bson.json_util import JSONMode, JSONOptions

READ = JSONOptions(datetime_conversion=DatetimeConversion.DATETIME_AUTO, tz_aware=False)
SHORT = JSONOptions(json_mode=JSONMode.LEGACY, strict_number_long=True, datetime_conversion=DatetimeConversion.DATETIME_AUTO)
EXACT = JSONOptions(json_mode=JSONMode.CANONICAL, datetime_conversion=DatetimeConversion.DATETIME_AUTO)
CODEC = CodecOptions(datetime_conversion=DatetimeConversion.DATETIME_AUTO)
OPS = "$group"
ONLY_THEIRS = ("enableOrderedIndex", "enableCompositeTerm", "enableLargeIndexKeys", "enableReducedWildcardTerms", "enableCompositeReducedCorrelatedTerms", "buildAsUnique")

class Skip(Exception): """Nothing that a client could ask a server."""
def doc(t):
    if t is None or t.startswith("\x01"): raise Skip("computed")
    try: v = bson.decode(bytes.fromhex(t[7:]), CODEC) if t.startswith("BSONHEX") else json_util.loads(t, json_options=READ)
    except Exception: raise Skip("no JSON") from None
    if not isinstance(v, dict): raise Skip("no document")
    return v
def lone(t):
    """The value of a document with one field."""
    d = doc(t)
    if len(d) != 1: raise Skip("more than one value")
    return next(iter(d.values()))
def written(cmd):
    raw = bson.encode(cmd, codec_options=CODEC)
    for o in (SHORT, EXACT):
        s = json_util.dumps(cmd, json_options=o, separators=(",", ":"), ensure_ascii=False)
        try:
            if bson.encode(json_util.loads(s, json_options=READ), codec_options=CODEC) == raw: return s
        except Exception: pass
    raise Skip("not to be written down")

WITH_EXPR = {"BSONSUMWITHEXPR": "$sum", "BSONAVERAGEWITHEXPR": "$avg", "BSONMAXWITHEXPR": "$max", "BSONMINWITHEXPR": "$min", "BSONFIRSTWITHEXPRINTERNAL": "$first", "BSONLASTWITHEXPRINTERNAL": "$last", "BSONFIRSTWITHEXPR": "$first", "BSONLASTWITHEXPR": "$last"}
COMPARE = {f"bson_dollar_{o}": f"${o}" for o in ("eq", "ne", "gt", "gte", "lt", "lte", "in", "nin", "all", "regex", "exists", "size", "type", "mod")}
def field(op, spec):
    """{path: value} for one operator."""
    d = doc(spec)
    if len(d) != 1: raise Skip("more than one path")
    k, v = next(iter(d.items())); return {k: v if op == "" else {op: v}}
def stage(f, a):
    """What a function does to a document, as stages of a pipeline."""
    if f in ("bson_dollar_project", "bson_dollar_project_find"): return [{"$project": doc(a[1])}]
    if f in ("bson_dollar_add_fields", "bson_dollar_set"): return [{"$addFields": doc(a[1])}]
    if f == "bson_dollar_unset": return [{"$unset": lone(a[1])}]
    if f == "bson_dollar_replace_root": return [{"$replaceRoot": doc(a[1])}]
    if f == "bson_expression_get": return [{"$project": {"_id": 0, "result": lone(a[1])}}]
    if f == "bson_dollar_unwind": return [{"$unwind": doc(a[1]) if a[1].lstrip().startswith("{") else a[1]}]
    if f == "bson_dollar_json_schema": return [{"$match": doc(a[1])}]
    if f in WITH_EXPR: return [{"$group": {"_id": None, "result": {WITH_EXPR[f]: lone(a[1])}}}]
    if f in ("bson_get_value", "bson_get_value_text"): return []
    raise Skip(f)
def source(t, depth=0):
    """Where a value comes from: (database, collection) or a document, and the stages on the way."""
    if t is None or depth > 20: raise Skip("nothing")
    if not t.startswith("\x01"): return doc(t), []
    m = json.loads(t[1:])
    if "from" in m: return tuple(m["from"]), []
    s, stages = source(m["a"][0], depth + 1); return s, stages + stage(m["f"], m["a"])

def aggregate(src, stages, **more):
    if isinstance(src, tuple): return src[0], {"aggregate": src[1], "pipeline": stages, "cursor": {}, **more}
    return "db", {"aggregate": 1, "pipeline": [{"$documents": {"$literal": [src]}}, *stages], "cursor": {}, **more}

DIRECT = {"update", "update_bulk", "update_txn_proc", "delete", "delete_txn_proc", "insert", "insert_bulk", "insert_txn_proc", "find_and_modify", "count_query", "distinct_query", "bson_aggregation_find", "bson_aggregation_pipeline", "bson_aggregation_count",
          "bson_aggregation_distinct", "bson_aggregation_update", "bson_aggregation_delete", "bson_aggregation_find_and_modify", "find_cursor_first_page", "aggregate_cursor_first_page", "create_collection_view", "create_indexes_non_concurrently",
          "create_indexes_background", "create_indexes", "drop_indexes", "list_indexes_cursor_first_page", "list_collections_cursor_first_page", "validate"}
ADMIN = {"create_user", "update_user", "drop_user", "users_info", "create_role", "update_role", "drop_role", "roles_info", "grant_roles_to_role", "revoke_roles_from_role", "grant_roles_to_user", "revoke_roles_from_user", "grant_privileges_to_role", "revoke_privileges_from_role", "connection_status", "compact", "bulkWrite", "list_databases"}
def record(t):
    """A row that a test makes a command of."""
    m = json.loads(t[1:]) if t and t.startswith("\x01") else {}
    if m.get("f") != "row_get_bson": return doc(t)
    try: row = json.loads(m["a"][0])
    except ValueError: raise Skip("a row") from None
    out = {}
    for k, v in row.items():
        if v is None: continue
        if isinstance(v, str) and v.startswith("\x01"): v = record(v)
        elif isinstance(v, str) and v.lstrip().startswith("{"): v = doc(v)
        out[k] = next(iter(v.values())) if isinstance(v, dict) and list(v) == [""] else v
    return out
def command(f, a):
    """The command that a call stands for: (database, command), or None if it is no command."""
    if f in DIRECT:
        if not a[0]: raise Skip("no database")
        c = record(a[1])
        if not c: raise Skip("an empty command")
        if next(iter(c)) == "aggregate" and "cursor" not in c and not c.get("explain"): c["cursor"] = {}
        if next(iter(c)) == "createIndexes":
            for i in c.get("indexes") if isinstance(c.get("indexes"), list) else []:
                if isinstance(i, dict): [i.pop(k, None) for k in ONLY_THEIRS]
        if f in ("insert", "insert_bulk", "insert_txn_proc") and len(a) > 2 and a[2] and "documents" not in c:
            d = doc(a[2]); c["documents"] = d[""] if list(d) == [""] else [d]
        return a[0], c
    if f in ADMIN:
        c = doc(a[0])
        if not c: raise Skip("an empty command")
        return c.pop("$db", "admin"), c
    if f == "create_collection": return a[0], {"create": a[1]}
    if f == "create_collection_with_options": return a[0], {"create": a[1], **doc(a[2])}
    if f == "drop_collection": return a[0], {"drop": a[1]}
    if f == "drop_database": return a[0], {"dropDatabase": 1}
    if f == "coll_mod": return a[0], doc(a[2]) or {"collMod": a[1]}
    if f == "rename_collection" and len(a) < 4: return "admin", doc(a[-1])
    if f == "rename_collection": return "admin", {"renameCollection": f"{a[0]}.{a[1]}", "to": f"{a[0]}.{a[2]}", "dropTarget": a[3] == "true"}
    if f == "coll_stats": return a[0], {"collStats": a[1], "scale": int(float(a[2] or 1))}
    if f == "db_stats": return a[0], {"dbStats": 1, "scale": int(float(a[1] or 1))}
    return None

def convert(path, out, skipped):
    lines, ids, statement, last = [], 0, [], None
    def emit(db, c):
        nonlocal last
        if not isinstance(db, str) or not db: raise Skip("no database")
        lines.append([db, c]); last = None
    def id_for(d):   # as drivers do
        nonlocal ids
        if "_id" in d: return d
        ids += 1; return {"_id": bson.ObjectId(f"{0x5f000000 + ids:08x}{'0' * 16}"), **d}
    def finish():
        """What one statement asked of collections and of single documents."""
        found = {}
        for f, a in statement:
            try:
                if f.startswith("op ") or f in COMPARE or f in ("bson_query_match", "evaluate_query_expression", "bson_orderby", "collection") or f in WITH_EXPR or f.startswith("bson_dollar_") or f == "bson_expression_get":
                    if f == "collection": found.setdefault(tuple(a), {"m": [], "s": None, "p": []}); continue
                    if f == "evaluate_query_expression": emit(*aggregate({"v": lone(a[1])}, [{"$match": {"v": doc(a[0])}}])); continue
                    s, stages = source(a[0])
                    if isinstance(s, dict) or stages:   # nothing here to put together
                        if f.startswith("op "): more = [{"$match": field(f[3:], a[1])}] if f[3:] else [{"$match": doc(a[1])}]
                        elif f == "bson_query_match":
                            o = doc(a[2]) if len(a) > 2 and a[2] else {}; more = [{"$match": doc(a[1])}]
                            emit(*aggregate(s, more, **({"let": o["let"]} if "let" in o else {}), **({"collation": {"locale": a[3]}} if len(a) > 3 and a[3] else {}))); continue
                        elif f in COMPARE or f == "bson_orderby": continue
                        else: more = stage(f, a)
                        if isinstance(s, dict): emit(*aggregate(s, stages + more)); continue
                        found.setdefault(s, {"m": [], "s": None, "p": []})["p"].append(stages + more); continue
                    w = found.setdefault(s, {"m": [], "s": None, "p": []})
                    if f == "op ": w["m"].append(doc(a[1]))
                    elif f.startswith("op "): w["m"].append(field(f[3:], a[1]))
                    elif f == "bson_orderby": w["s"] = {**(w["s"] or {}), **doc(a[1])}
                    elif f in COMPARE: continue
                    else: w["p"].append(stage(f, a))
            except Skip as e: skipped[f"{f}: {e}"] = skipped.get(f"{f}: {e}", 0) + 1
        for (db, c), w in found.items():
            if not (w["m"] or w["s"] or w["p"]): w["m"] = [{}]
            m = [x for x in w["m"] if x]; f = {} if not m else m[0] if len(m) == 1 else {"$and": m}; s = {"$sort": {**(w["s"] or {}), "_id": 1}}
            if any("$text" in x for x in m) and not w["s"]: s = {"$sort": {"_id": 1}}
            try:
                if not w["p"]: emit(db, {"find": c, "filter": f, "sort": s["$sort"]})
                for p in w["p"]: emit(db, {"aggregate": c, "pipeline": [{"$match": f}, s, *p], "cursor": {}})
            except Skip as e: skipped[str(e)] = skipped.get(str(e), 0) + 1
        statement.clear()
    for l in open(path):
        r = json.loads(l)
        if "sql" in r:
            finish()
            for w in re.findall(r"^\s*(begin|start transaction|rollback|abort|commit|end)\b[^;()]*;", re.sub(r"\$(\w*)\$.*?\$\1\$", "", r["sql"], flags=re.S), re.I | re.M):
                w = w.lower(); lines.append("begin" if w in ("begin", "start transaction") else "rollback" if w in ("rollback", "abort") else "commit"); last = None
            continue
        f, a = r["f"], r["a"]
        try:
            if f == "insert_one":
                if not a[0] or not a[1]: raise Skip("no collection")
                d = id_for(doc(a[2]))
                if last and last[0] == (a[0], a[1]):
                    last[2] += len(a[2])
                    if len(last[1]) < 1000 and last[2] < 100_000: last[1].append(d)   # loops that insert no end of documents
                    continue
                docs = [d]; lines.append([a[0], {"insert": a[1], "ordered": False, "documents": docs}]); last = [(a[0], a[1]), docs, len(a[2])]; continue
            if f == "update_bson_document":
                d, u = doc(a[0]), lone(a[1]); q = doc(a[2]) if a[2] else {}
                more = {"arrayFilters": x} if len(a) > 3 and a[3] and (x := lone(a[3])) else {}
                emit("db", {"delete": "one", "deletes": [{"q": {}, "limit": 0}]})
                if d: emit("db", {"insert": "one", "documents": [id_for(d)]})
                emit("db", {"findAndModify": "one", "query": q, "update": u, "new": True, **({} if d else {"upsert": True}), **more}); continue
            c = command(f, a)
            if c:
                db, c = c
                if not c: raise Skip("an empty command")
                if next(iter(c)) == "insert" and isinstance(c.get("documents"), list): c["documents"] = [id_for(d) if isinstance(d, dict) else d for d in c["documents"]]
                emit(db, c); continue
            statement.append((f, a))
        except Skip as e: k = f"{f}: {e}"; skipped[k] = skipped.get(k, 0) + 1
    finish()
    done = []
    for x in lines:
        if isinstance(x, str): done.append(json.dumps(x)); continue
        try:
            w = written(x[1])
            if len(w) > 250_000: raise Skip("too long")
            done.append(json.dumps(x[0]) + "\t" + w)
        except (Skip, bson.errors.InvalidDocument, OverflowError) as e: skipped["unwritable"] = skipped.get("unwritable", 0) + 1
    # a transaction in which nothing is left
    text = "\n".join(done); n = sum(isinstance(x, list) for x in lines)
    if n: open(f"{out}/{os.path.basename(path)[:-6]}.txt", "w").write(text + "\n")
    return n

if __name__ == "__main__":
    os.makedirs(sys.argv[2], exist_ok=True); skipped, total = {}, 0
    for f in sorted(glob.glob(f"{sys.argv[1]}/*.jsonl")): total += convert(f, sys.argv[2], skipped)
    print(total, "commands"); print("\n".join(f"{n:6} {k}" for k, n in sorted(skipped.items(), key=lambda x: -x[1])[:int(os.environ.get("SHOW", 40))]))
