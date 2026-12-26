#!/usr/bin/env python3
"""Makes the SQL that puts recording functions in the place of DocumentDB's extension. usage: stand_in.py DOCUMENTDB_DIR > stand_in.sql
Each function answers nothing useful, but tells what it was called with in a notice."""
import glob, os, re, sys
root = sys.argv[1]
MACROS = {"__API_SCHEMA_V2__": "documentdb_api", "__API_SCHEMA__": "documentdb_api", "__API_CATALOG_SCHEMA_V2__": "documentdb_api_catalog", "__API_CATALOG_SCHEMA__": "documentdb_api_catalog",
          "__API_SCHEMA_INTERNAL_V2__": "documentdb_api_internal", "__API_SCHEMA_INTERNAL__": "documentdb_api_internal", "__CORE_SCHEMA_V2__": "documentdb_core", "__CORE_SCHEMA__": "documentdb_core",
          "__API_DATA_SCHEMA__": "documentdb_data", "__EXTENSION_OBJECT__(": "(", "__API_CATALOG_TO_CORE_SCHEMA__":"documentdb_core"}
def version(f):
    m = re.search(r"--(latest|[\d.]+-\d+)\.sql", f); return (9999,) if not m or m[1] == "latest" else tuple(int(x) for x in re.split(r"[.-]", m[1]))
def split(s, sep=","):
    out, depth, quote, cur = [], 0, False, ""
    for ch in s:
        if ch == "'": quote = not quote
        if not quote:
            if ch in "([": depth += 1
            if ch in ")]": depth -= 1
            if ch == sep and depth == 0: out.append(cur); cur = ""; continue
        cur += ch
    return [x.strip() for x in out + [cur] if x.strip()]
def balanced(s, i):
    depth, quote = 0, False
    for j in range(i, len(s)):
        if s[j] == "'": quote = not quote
        if quote: continue
        if s[j] == "(": depth += 1
        if s[j] == ")":
            depth -= 1
            if not depth: return j
print("""\\set ON_ERROR_STOP on
CREATE SCHEMA documentdb_core; CREATE SCHEMA documentdb_api; CREATE SCHEMA documentdb_api_catalog; CREATE SCHEMA documentdb_api_internal; CREATE SCHEMA documentdb_data;
CREATE SCHEMA documentdb_api_v2; CREATE SCHEMA documentdb_api_internal_readonly; CREATE SCHEMA documentdb_api_internal_readwrite; CREATE SCHEMA documentdb_api_internal_admin; CREATE SCHEMA documentdb_api_internal_bgworker; CREATE SCHEMA documentdb_extended_rum; CREATE SCHEMA documentdb_api_distributed; CREATE SCHEMA dt;
SET client_min_messages TO error;""")
for sch, t in (("documentdb_core", "bson"), ("documentdb_core", "bsonquery"), ("documentdb_core", "bsonsequence"), ("documentdb_api_catalog", "bsonindexterm"), ("documentdb_api_catalog", "bsonindexbounds"), ("documentdb_api_catalog", "bsonaggvalue"), ("documentdb_api_catalog", "bsonfirstlastnstate")):
    n = f"{sch}.{t}"
    print(f"CREATE TYPE {n}; CREATE FUNCTION {sch}.{t}_in(cstring) RETURNS {n} LANGUAGE internal IMMUTABLE STRICT AS 'textin'; CREATE FUNCTION {sch}.{t}_out({n}) RETURNS cstring LANGUAGE internal IMMUTABLE STRICT AS 'textout'; CREATE TYPE {n} (INPUT={sch}.{t}_in, OUTPUT={sch}.{t}_out, LIKE=text);")
print("""CREATE CAST (documentdb_core.bson AS documentdb_core.bsonsequence) WITHOUT FUNCTION AS IMPLICIT;
CREATE CAST (documentdb_core.bson AS documentdb_core.bsonquery) WITHOUT FUNCTION AS IMPLICIT;
CREATE CAST (documentdb_core.bsonquery AS documentdb_core.bson) WITHOUT FUNCTION AS IMPLICIT;
CREATE FUNCTION documentdb_core.bson_eq(documentdb_core.bson, documentdb_core.bson) RETURNS bool LANGUAGE internal IMMUTABLE STRICT AS 'byteaeq';
CREATE FUNCTION documentdb_core.bson_cmp(documentdb_core.bson, documentdb_core.bson) RETURNS int LANGUAGE internal IMMUTABLE STRICT AS 'byteacmp';
CREATE FUNCTION dt.lt(documentdb_core.bson, documentdb_core.bson) RETURNS bool LANGUAGE internal IMMUTABLE STRICT AS 'bytealt';
CREATE FUNCTION dt.le(documentdb_core.bson, documentdb_core.bson) RETURNS bool LANGUAGE internal IMMUTABLE STRICT AS 'byteale';
CREATE FUNCTION dt.gt(documentdb_core.bson, documentdb_core.bson) RETURNS bool LANGUAGE internal IMMUTABLE STRICT AS 'byteagt';
CREATE FUNCTION dt.ge(documentdb_core.bson, documentdb_core.bson) RETURNS bool LANGUAGE internal IMMUTABLE STRICT AS 'byteage';
CREATE FUNCTION documentdb_core.bson_hash(documentdb_core.bson) RETURNS int LANGUAGE internal IMMUTABLE STRICT AS 'hashvarlena';
CREATE OPERATOR documentdb_core.= (LEFTARG=documentdb_core.bson, RIGHTARG=documentdb_core.bson, FUNCTION=documentdb_core.bson_eq, COMMUTATOR=OPERATOR(documentdb_core.=), HASHES, MERGES);
CREATE OPERATOR documentdb_core.< (LEFTARG=documentdb_core.bson, RIGHTARG=documentdb_core.bson, FUNCTION=dt.lt);
CREATE OPERATOR documentdb_core.<= (LEFTARG=documentdb_core.bson, RIGHTARG=documentdb_core.bson, FUNCTION=dt.le);
CREATE OPERATOR documentdb_core.> (LEFTARG=documentdb_core.bson, RIGHTARG=documentdb_core.bson, FUNCTION=dt.gt);
CREATE OPERATOR documentdb_core.>= (LEFTARG=documentdb_core.bson, RIGHTARG=documentdb_core.bson, FUNCTION=dt.ge);
CREATE OPERATOR CLASS documentdb_core.bson_ops DEFAULT FOR TYPE documentdb_core.bson USING btree AS OPERATOR 1 documentdb_core.<, OPERATOR 2 documentdb_core.<=, OPERATOR 3 documentdb_core.=, OPERATOR 4 documentdb_core.>=, OPERATOR 5 documentdb_core.>, FUNCTION 1 documentdb_core.bson_cmp(documentdb_core.bson, documentdb_core.bson);
CREATE OPERATOR CLASS documentdb_core.bson_hops DEFAULT FOR TYPE documentdb_core.bson USING hash AS OPERATOR 1 documentdb_core.=, FUNCTION 1 documentdb_core.bson_hash(documentdb_core.bson);
CREATE FUNCTION dt.tell(name text, args text[]) RETURNS void LANGUAGE plpgsql AS $$ BEGIN RAISE INFO USING MESSAGE = '@CALL ' || json_build_object('f', name, 'a', args)::text; END $$;
CREATE FUNCTION documentdb_api.collection(text, text, OUT shard_key_value bigint, OUT object_id documentdb_core.bson, OUT document documentdb_core.bson, OUT creation_time timestamptz) RETURNS SETOF record LANGUAGE plpgsql AS $$
 BEGIN PERFORM dt.tell('collection', ARRAY[$1, $2]); shard_key_value := 1; object_id := ('{"":1}')::documentdb_core.bson; document := (E'\\x01' || json_build_object('from', ARRAY[$1, $2])::text)::documentdb_core.bson; RETURN NEXT; END $$;
SET check_function_bodies TO off;""")
seen = {"documentdb_api.collection", "documentdb_core.bson_in", "documentdb_core.bson_out"}; n = 0
def types(p):   # the types of what goes in
    return [x["type"] for x in p if x["mode"] in ("IN", "INOUT", "VARIADIC")]
files = sorted(glob.glob(f"{root}/pg_documentdb_core/sql/udfs/**/*.sql", recursive=True) + glob.glob(f"{root}/pg_documentdb/sql/udfs/**/*.sql", recursive=True) + glob.glob(f"{root}/pg_documentdb/sql/schema/*.sql", recursive=True), key=version, reverse=True)
sigs = set(seen)
for f in files:
    s = open(f).read()
    for k in sorted(MACROS, key=len, reverse=True): s = s.replace(k, MACROS[k])
    s = re.sub(r"/\*.*?\*/", "", s, flags=re.S); s = re.sub(r"--[^\n]*", "", s)
    for m in re.finditer(r"CREATE\s+(?:OR\s+REPLACE\s+)?(FUNCTION|PROCEDURE|AGGREGATE)\s+([\w.]+)\s*\(", s, re.I):
        kind, name = m[1].upper(), m[2]; j = balanced(s, m.end() - 1)
        if name.startswith("documentdb_core.bson_hash") or "." not in name or name in seen: continue
        params = []
        for a in split(s[m.end():j]):
            dflt = re.split(r"\s+default\s+|\s*:?=\s*", a, maxsplit=1, flags=re.I); d = dflt[1] if len(dflt) > 1 else None; w = dflt[0].split()
            mode = "IN"
            if len(w) > 2 and w[1].upper() in ("OUT", "INOUT", "IN"): w = [w[1], w[0], *w[2:]]
            if w[0].upper() in ("OUT", "INOUT", "IN", "VARIADIC") and len(w) > 1: mode = w[0].upper(); w = w[1:]
            nm = w[0] if len(w) > 1 and not (w[0].lower() in ("double", "timestamp", "character")) else ""; ty = " ".join(w[1:] if nm else w)
            params.append({"mode": mode, "name": nm, "type": ty, "d": d})
        sig = f"{name}({','.join(t.lower().replace('documentdb_core.', '') for t in types(params))})"
        if sig in sigs or any(t.lower() in ("internal", "cstring") for t in types(params)): continue
        # an older version of a function is not wanted beside the newest
        if any(x.startswith(name + "(") for x in sigs) and version(f) != (9999,) : continue
        sigs.add(sig)
        ins = [p for p in params if p["mode"] in ("IN", "INOUT", "VARIADIC")]; outs = [p for p in params if p["mode"] in ("OUT", "INOUT")]
        args = "ARRAY[" + ", ".join(f"${i + 1}::text" for i in range(len(ins))) + "]::text[]"; short = name.split(".")[1]
        decl = ", ".join(" ".join(x for x in (p["mode"], p["name"], p["type"], f"DEFAULT {p['d']}" if p["d"] else "") if x) for p in params)
        if kind == "AGGREGATE":
            if "order by" in decl.lower(): continue
            print(f"DO $x$ BEGIN CREATE FUNCTION dt.step_{n}(text, {', '.join(types(params))}) RETURNS text LANGUAGE plpgsql AS $$ BEGIN IF $1 IS NULL THEN PERFORM dt.tell('{short}', ARRAY[{', '.join(f'${i + 2}::text' for i in range(len(ins)))}]::text[]); END IF; RETURN ''; END $$; CREATE FUNCTION dt.end_{n}(text) RETURNS documentdb_core.bson LANGUAGE sql AS 'SELECT ''{{}}''::documentdb_core.bson'; CREATE AGGREGATE {name}({', '.join(types(params))}) (SFUNC=dt.step_{n}, STYPE=text, FINALFUNC=dt.end_{n}); EXCEPTION WHEN others THEN RAISE WARNING '{sig[:80]}: %', SQLERRM; END $x$;"); n += 1; continue
        ret = re.match(r"\s*RETURNS\s+(SETOF\s+|TABLE\s*\([^)]*\)|)([\w.]+(?:\s*\[\])?|)", s[j + 1:], re.I); one = "bson"
        rt = (ret[1] + ret[2]).strip() if ret else ""
        if rt.lower().startswith("table"): rt = re.match(r"\s*RETURNS\s+(TABLE\s*\([^)]*\))", s[j + 1:], re.I)[1]
        marked = f"(E'\\x01' || json_build_object('f', '{short}', 'a', {args})::text)::documentdb_core.bson"
        body = f"PERFORM dt.tell('{short}', {args}); "
        isbson = lambda t: t.split(".")[-1].lower() == "bson"
        if rt.lower().startswith("table"): body += "RETURN NEXT;"
        else:
            for p in outs:
                if isbson(p["type"]) and p["name"]: body += f"{p['name']} := {marked}; "
                if p["type"].lower() in ("bool", "boolean") and p["name"]: body += f"{p['name']} := true; "
            setof = rt.lower().startswith("setof"); base = re.sub(r"(?i)^setof\s+", "", rt)
            if setof: body += "RETURN NEXT;" if outs else (f"RETURN NEXT {marked};" if isbson(base) else ("RETURN;" ))
            elif kind == "FUNCTION" and base.lower() == "void": body += "RETURN;"
            elif kind == "FUNCTION" and not outs: body += f"RETURN {marked if isbson(base) else 'true' if base.lower() in ('bool', 'boolean') else 'NULL'};"
        if base_bad := (kind == "FUNCTION" and rt.lower() in ("internal", "index_am_handler", "cstring", "trigger")): continue
        names = [p["name"].lower() for p in ins if p["name"]]
        if any(p["mode"] == "OUT" and p["name"].lower() in names for p in outs):   # PL/pgSQL wants different names
            give = ", ".join(marked if isbson(p["type"]) else "true" if p["type"].lower() in ("bool", "boolean") else f"NULL::{p['type']}" for p in outs)
            print(f"DO $x$ BEGIN CREATE {kind} {name}({decl}) RETURNS {rt} LANGUAGE sql VOLATILE AS $q$ SELECT dt.tell('{short}', {args}); SELECT {give} $q$; EXCEPTION WHEN others THEN RAISE WARNING '{sig[:80]}: %', SQLERRM; END $x$;"); continue
        # as written, but not strict: a call with NULL counts too
        print(f"DO $x$ BEGIN CREATE {kind} {name}({decl}) {'RETURNS ' + rt if rt and kind == 'FUNCTION' else ''} LANGUAGE plpgsql AS $q$ BEGIN {body} END $q$; EXCEPTION WHEN others THEN RAISE WARNING '{sig[:80].replace(chr(39), '')}: %', SQLERRM; END $x$;")
# operators on documents
OPS = {"@@": "", "@=": "$eq", "@!=": "$ne", "@>": "$gt", "@>=": "$gte", "@<": "$lt", "@<=": "$lte", "@*=": "$in", "@!*=": "$nin", "@&=": "$all", "@~": "$regex", "@?": "$exists", "@#": "$type", "@@#": "$size", "@#?": "$elemMatch", "@%": "$mod", "@!&": "$bitsAllClear", "@&": "$bitsAllSet", "@!|": "$bitsAnyClear", "@|": "$bitsAnySet", "@#%": "$text"}
for i, (o, q) in enumerate(OPS.items()):
    print(f"CREATE FUNCTION dt.op_{i}(documentdb_core.bson, documentdb_core.bson) RETURNS bool LANGUAGE plpgsql AS $$ BEGIN PERFORM dt.tell('op {q}', ARRAY[$1::text, $2::text]); RETURN true; END $$;")
    for sch in ("documentdb_api_catalog",):
        print(f"DO $x$ BEGIN CREATE OPERATOR {sch}.{o} (LEFTARG=documentdb_core.bson, RIGHTARG=documentdb_core.bson, FUNCTION=dt.op_{i}); EXCEPTION WHEN others THEN RAISE WARNING 'operator {o.replace("%", "%%")}: %', SQLERRM; END $x$;")
print("""CREATE TABLE documentdb_api_catalog.collections(database_name text, collection_name text, collection_id bigint, shard_key documentdb_core.bson, collection_uuid uuid, view_definition documentdb_core.bson, validator documentdb_core.bson, validation_level text, validation_action text);
CREATE TABLE documentdb_api_catalog.collection_indexes(collection_id bigint, index_id int, index_spec text, index_is_valid bool);
CREATE FUNCTION dt.path(documentdb_core.bson, text) RETURNS documentdb_core.bson LANGUAGE sql IMMUTABLE AS 'SELECT NULL::documentdb_core.bson';
CREATE FUNCTION dt.path_text(documentdb_core.bson, text) RETURNS text LANGUAGE sql IMMUTABLE AS 'SELECT NULL::text';
CREATE OPERATOR documentdb_api_catalog.-> (LEFTARG=documentdb_core.bson, RIGHTARG=text, FUNCTION=dt.path); CREATE OPERATOR documentdb_api_catalog.->> (LEFTARG=documentdb_core.bson, RIGHTARG=text, FUNCTION=dt.path_text);
CREATE SCHEMA documentdb_test_helpers; CREATE SCHEMA documentdb_distributed_test_helpers;""")
