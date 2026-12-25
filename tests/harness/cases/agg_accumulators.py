"""Accumulators in $group, and what else takes them ($bucket, $bucketAuto)."""
from oplib import *

CASES = []
add = adder(CASES)
AC = "Accumulators"
S1 = {"$sort": {"_id": 1}}
G = [{"_id": i, "g": g, "v": v, "w": w, "a": a, "o": o} for i, (g, v, w, a, o) in enumerate([
    ("a", 5, 1, [1, 2], {"x": 1}), ("a", L(7), 3, [2, 3], {"y": 2}), ("a", 2.5, 2, [], {"x": 5, "z": None}), ("b", Dec("1.10"), 1, [[1]], {}), ("b", -3, 1, [None, 1], {"x": {"q": 1}}), ("c", None, 9, [5], None), ("d", 1, None, [3, 3, 1], {"a": 1}), ("d", 1.0, 2, [1.0], {"a": 2, "b": 3})])] + [{"_id": 20, "g": "c"}, {"_id": 21, "g": "e"}]
SIMPLE = ["$sum", "$avg", "$min", "$max", "$first", "$last", "$push", "$addToSet", "$mergeObjects", "$stdDevPop", "$stdDevSamp", "$setUnion", "$concatArrays"]
ANYORDER = ["$addToSet", "$setUnion"]
FIELD = {"$mergeObjects": "$o", "$setUnion": "$a", "$concatArrays": "$a"}
SETS = ["cursor.firstBatch.*.r"]
def group(e, key="$g", before=(S1,), **k): return agg([*before, {"$group": {"_id": key, "r": e}}, S1], **k)
def acc(feature, name, docs, es, key="$g", before=(S1,), run=maybe, **k): return case(AC, feature, name, {"c": docs}, [run(group(e, key, before)) for e in es], state=False, **({"sets": SETS} if feature in ANYORDER else {}), **k)
def over_types(op, make, name="a value of every type"):
    """One group of each type alone, each type after a number, and all of them together."""
    n = {} if op not in ANYORDER else {"sets": SETS}
    two = [{"_id": f"{k} {i}", "k": k, **d} for k, v in TYPES.items() for i, d in enumerate(({"v": 2, "s": 1}, {"s": 2} if k == "missing" else {"v": v, "s": 2}))]
    one = [{"_id": k} if k == "missing" else {"_id": k, "v": v} for k, v in TYPES.items()]
    return [case(AC, op, name, {"c": one}, [maybe(agg([{"$match": {"_id": k}}, {"$group": {"_id": "$_id", "r": make("$v")}}])) for k in TYPES], state=False, **n),
            case(AC, op, name + ", after a number", {"c": two}, [maybe(agg([{"$match": {"k": k}}, {"$sort": {"s": 1}}, {"$group": {"_id": "$k", "r": make("$v")}}])) for k in TYPES], state=False, **n),
            case(AC, op, name + ", before a number", {"c": two}, [maybe(agg([{"$match": {"k": k}}, {"$sort": {"s": -1}}, {"$group": {"_id": "$k", "r": make("$v")}}])) for k in TYPES], state=False, **n),
            case(AC, op, name + ", constant", {"c": [{"_id": 1}, {"_id": 2}]}, [maybe(agg([{"$group": {"_id": None, "r": make(lit(v))}}])) for k, v in TYPES.items() if k in CORE and k != "missing"], state=False, **n),
            case(AC, op, name + ", all in one group", {"c": one}, [maybe(agg([S1, {"$match": {"_id": {"$regex": p}}}, {"$group": {"_id": None, "r": make("$v")}}])) for p in ("", "^(int|long|missing|null)", "^(double|int)", "^(int|decimal)", "^(object|missing|null)", "^(array|missing)", "^string", "^(date|string)", "^(infinity|-inf|nan)")], state=False, **n)]
def places(op, e, docs=G):
    """Next to other accumulators, in the stages that group, after $unwind, and over many documents."""
    x = {"sets": SETS + ["cursor.firstBatch.*.r2"]} if op in ANYORDER else {}
    return case(AC, op, "in every stage that takes accumulators", {"c": docs, "big": [{"_id": i, "g": "abcd"[i % 4], "v": i * 37 % 101, "a": [i % 9], "o": {f"k{i % 12}": i}, "w": i % 13} for i in range(3000)]}, [
        maybe(agg([S1, {"$group": {"_id": "$g", "r": e, "n": {"$sum": 1}, "r2": e}}, S1])), maybe(agg([S1, {"$group": {"_id": None, "r": e}}])), maybe(agg([{"$match": {"_id": -1}}, {"$group": {"_id": None, "r": e}}])), maybe(agg([S1, {"$group": {"_id": {"a": "$g", "b": {"$type": "$v"}}, "r": e}}, S1])),
        maybe(agg([S1, {"$bucket": {"groupBy": "$_id", "boundaries": [0, 3, 100], "output": {"r": e}}}])), maybe(agg([S1, {"$bucketAuto": {"groupBy": "$_id", "buckets": 3, "output": {"r": e}}}])), maybe(agg([S1, {"$group": {"_id": "$g", "r": e}}, S1], "big")), maybe(agg([S1, {"$facet": {"f": [{"$group": {"_id": "$g", "r": e}}, S1]}}]) | {"cursor": {}}) if not x else maybe(agg([{"$count": "n"}])),
        maybe(agg([S1, {"$unwind": "$a"}, {"$group": {"_id": "$g", "r": e}}, S1])), maybe(agg([S1, {"$group": {"_id": "$g", "r": e}}, {"$match": {"r": {"$ne": None}}}, S1])), maybe(agg([S1, {"$group": {"_id": "$g", "r": e}}, S1], allowDiskUse=False))], state=False, **x)

for op in SIMPLE:
    f = FIELD.get(op, "$v")
    add(over_types(op, lambda x: {op: x}), places(op, {op: f}), broken(op, {"c": G}, {op: {"$ifNull": [f, None]}}, group, area=AC, state=False, **({"sets": SETS} if op in ANYORDER else {})),
        acc(op, "expressions, lists and what isn't a field", G, [{op: x} for x in (f, [f], [], [f, f], {"$ifNull": [f, 0]}, {"$multiply": ["$w", 2]}, "$none", "$$ROOT", "$$ROOT.v", "$$REMOVE", {"x": f}, {"$cond": [{"$gt": ["$w", 1]}, f, "$$REMOVE"]}, None, 1, "x", "$o.x", "$a", [["$v"]], {"$nope": 1}, "$$nope", {"$let": {"vars": {"q": f}, "in": "$$q"}}, {})]))
NUMBERS_ = [[1, 2, 3], [I32 - 1, 1], [L(I64 - 1), 1], [L(I64 - 1), 1, -1], [0.1] * 10, [1e16, 1.0, -1e16], [1, L(1)], [1, 0.5], [1, Dec("0.5")], [0.1, Dec("0.1")], [INF, -INF], [INF, 1], [NAN, 1], [Dec("NaN"), 1], [None, None], ["x", 1], [-0.0], [-0.0, 0], [0], [1e308, 1e308], [Dec("9E+6144"), Dec("9E+6144")], [5], [5, 5, 5], [1.5, 2.5, 3.5, 10], list(range(100)), [True, 1], [-I32, -1], [L(-I64), -1], [1e-300, 1e300], [Dec("1E-6000"), 1]]
for op in ("$sum", "$avg", "$min", "$max", "$stdDevPop", "$stdDevSamp"):
    add(case(AC, op, "numbers at the edges of their types", {"c": [{"_id": f"{i} {n}", "i": i, "v": v} for i, l in enumerate(NUMBERS_) for n, v in enumerate(l)]}, [maybe(agg([{"$match": {"i": i}}, {"$sort": {"_id": 1}}, {"$group": {"_id": None, "r": {op: "$v"}}}])) for i in range(len(NUMBERS_))], state=False))
add(case(AC, "$count", "without arguments", {"c": G}, [maybe(group({"$count": x})) for x in ({}, 1, None, [], "", "$v", {"a": 1}, [{}])] + [maybe(agg([{"$group": {"_id": None, "r": {"$count": {}}, "s": {"$sum": 1}}}])), maybe(agg([{"$match": {"_id": -5}}, {"$group": {"_id": None, "r": {"$count": {}}}}]))], state=False), places("$count", {"$count": {}}),
    acc("$push", "documents, missing fields and order", G, [{"$push": x} for x in ({"v": "$v", "w": "$w"}, {"v": "$none"}, "$none", ["$v", "$none"], "$$ROOT", {"$cond": [{"$eq": ["$w", 1]}, "$v", "$$REMOVE"]})]), acc("$push", "in the order of a sort", G, [{"$push": "$_id"}, {"$push": "$v"}], before=({"$sort": {"w": -1, "_id": 1}},)),
    acc("$addToSet", "what counts as equal", [{"_id": i, "g": 1, "v": v} for i, v in enumerate([1, 1, "a", "a", [1, 2], [2, 1], [1, 2], {"a": 1, "b": 2}, {"b": 2, "a": 1}, {"a": 1, "b": 2}, None, None, True, D(2024, 1, 1), D(2024, 1, 1), NAN, NAN, "A"])] + [{"_id": 99, "g": 1}], [{"$addToSet": "$v"}, {"$addToSet": {"x": "$v"}}, {"$addToSet": {"$type": "$v"}}]),
    case(AC, "$addToSet", "numbers of different types that are equal", {"c": [{"_id": i, "v": v} for i, v in enumerate([1, 1.0, L(1), Dec("1"), Dec("1.0"), 0, -0.0, 0.1, Dec("0.1")])]}, [agg([S1, {"$group": {"_id": None, "r": {"$addToSet": "$v"}}}, {"$project": {"n": {"$size": "$r"}}}])], state=False),
    acc("$mergeObjects", "later fields win", [{"_id": i, "g": 1, "o": o} for i, o in enumerate([{"a": 1, "b": 1}, {"b": 2, "c": {"x": 1}}, None, {"c": {"y": 1}}, {"a": None}])] + [{"_id": 9, "g": 1}], [{"$mergeObjects": "$o"}, {"$mergeObjects": {"k": "$_id"}}, {"$mergeObjects": {"k": "$none"}}, {"$mergeObjects": "$$ROOT"}]),
    acc("$mergeObjects", "of what isn't a document", G, [{"$mergeObjects": x} for x in ("$v", "$a", "x", ["$o"], ["$o", "$o"])]), acc("$first", "after sorts", G, [{"$first": "$v"}, {"$first": "$none"}, {"$first": {"a": "$v"}}, {"$first": "$$ROOT"}], before=({"$sort": {"w": -1, "_id": 1}},)), acc("$last", "after sorts", G, [{"$last": "$v"}, {"$last": "$none"}, {"$last": {"a": "$v"}}, {"$last": "$$ROOT"}], before=({"$sort": {"w": -1, "_id": 1}},)),
    acc("$concatArrays", "arrays, missing and null", [{"_id": 1, "g": 1, "a": [1, 2]}, {"_id": 2, "g": 1}, {"_id": 3, "g": 1, "a": [[3], 1]}, {"_id": 4, "g": 2, "a": []}, {"_id": 5, "g": 3}], [{"$concatArrays": "$a"}, {"$concatArrays": ["$a"]}, {"$concatArrays": [["$_id"]]}, {"$concatArrays": {"$ifNull": ["$a", []]}}, {"$concatArrays": "$_id"}]), acc("$concatArrays", "null", [{"_id": 1, "g": 1, "a": [1]}, {"_id": 2, "g": 1, "a": None}], [{"$concatArrays": "$a"}]),
    acc("$setUnion", "arrays, missing and null", [{"_id": 1, "g": 1, "a": [1, 2, 1]}, {"_id": 2, "g": 1}, {"_id": 3, "g": 1, "a": [[3], 1, 2.5]}, {"_id": 4, "g": 2, "a": []}, {"_id": 5, "g": 3}], [{"$setUnion": "$a"}, {"$setUnion": ["$a"]}, {"$setUnion": {"$ifNull": ["$a", []]}}, {"$setUnion": "$_id"}]), acc("$setUnion", "null", [{"_id": 1, "g": 1, "a": [1]}, {"_id": 2, "g": 1, "a": None}], [{"$setUnion": "$a"}]))
for op in ("$firstN", "$lastN", "$minN", "$maxN"):
    f = lambda i, n: {op: {"input": i, "n": n}}
    add(over_types(op, lambda x: f(x, 2)), over_types(op, lambda x: {op: {"input": 1, "n": x}}, "n of every type")[3], places(op, f("$v", 2)), broken(op, {"c": G}, {op: {"input": "$v", "n": 2}}, group, area=AC, state=False, fields=True),
        acc(op, "counts", G, [f("$w", n) for n in (1, 2, 100, L(2), 2.0, 0, -1, 1.5, "x", None, "$w", "$$ROOT.w", {"$add": [1, 1]})] + [f("$none", 2), f(["$w", "$_id"], 2), f({"w": "$w"}, 1), f("$a", 2)]), case(AC, op, "n from the key", {"c": [{"_id": i, "g": 1 + i % 3, "v": i * 7 % 11} for i in range(11)]}, [maybe(group(f("$v", n))) for n in ({"$add": ["$_id", 1]}, "$_id", "$g")] + [maybe(group(f("$v", "$n"), {"n": "$g"})), maybe(group(f("$v", "$_id.n"), {"n": "$g"})), maybe(group(f("$v", "$_id"), "$g"))], state=False))
B = [{"_id": i, "g": "ab"[i % 2], "p": p, "q": q} for i, (p, q) in enumerate([(5, "x"), (3, "y"), (5, "w"), (None, "z"), (9, "a"), ([1, 20], "arr"), (L(5), "b"), (7.5, None)])] + [{"_id": 20, "g": "a"}, {"_id": 21, "g": "c"}]
for op in ("$top", "$topN", "$bottom", "$bottomN"):
    k = {"n": 2} if op.endswith("N") else {}
    f = lambda s, o, **m: {op: {"sortBy": s, "output": o, **k, **m}}
    add(acc(op, "orders and outputs", B, [f(s, o) for s in ({"p": 1, "_id": 1}, {"p": -1, "_id": 1}, {"q": 1, "_id": -1}, {"_id": 1}, {"none": 1, "_id": -1}, {"p": 1, "q": -1, "_id": 1}) for o in ("$_id", ["$p", "$q"], {"a": "$q"}, "$none", "$$ROOT", 5)]), over_types(op, lambda x: f({"v": 1}, x)), places(op, f({"v": 1, "_id": 1}, "$_id")), broken(op, {"c": B}, f({"p": 1, "_id": -1}, "$q"), group, area=AC, state=False, fields=True),
        acc(op, "sorts that are refused", B, [f(s, 1) for s in ({}, {"p": 0}, {"p": 2}, {"p": "x"}, {"$p": 1}, {"p.": 1}, {"": 1}, {"p": {"$meta": "textScore"}}, 1, "p", [], None)]), case(AC, op, "sorted by values of every type", {"c": TYPE_DOCS}, [agg([{"$group": {"_id": None, "r": f({"v": d, "_id": e}, "$_id")}}]) for d in (1, -1) for e in (1, -1)], state=False))
    if k: add(acc(op, "counts", B, [f({"p": 1, "_id": 1}, "$_id", n=n) for n in (1, 3, 100, L(2), 2.0, 0, -1, 1.5, "x", None, "$p", {"$add": [1, 1]})]))
NUMS = [{"_id": i, "g": "abc"[i % 3], "v": v} for i, v in enumerate([5, L(2), 7.5, Dec("1.5"), None, "x", 3, 3, 9, -2, 0.0, 100, [1, 2], True, 8, 8, 1])] + [{"_id": 50, "g": "z"}, {"_id": 51, "g": "y", "v": 1}, {"_id": 52, "g": "y", "v": 2}]
for op, x in (("$median", {}), ("$percentile", {"p": [0.25, 0.9]})):
    f = lambda i="$v", m="approximate", **k: {op: {"input": i, **x, "method": m, **k}}
    add(over_types(op, f), places(op, f()), broken(op, {"c": NUMS}, f(), group, area=AC, state=False, fields=True), acc(op, "methods and inputs", NUMS, [f(m=m) for m in ("approximate", "discrete", "continuous", "x")] + [f(i) for i in (["$v"], {"$add": ["$_id", 1]}, "$none", 5, "x")]),
        case(AC, op, "groups of other sizes", {"c": [{"_id": f"{n} {i}", "n": n, "v": i * 7 % 101} for n in (1, 2, 3, 4, 5, 10, 11, 99, 100) for i in range(n)]}, [maybe(agg([{"$group": {"_id": "$n", "r": f(m=m)}}, S1])) for m in ("approximate", "discrete", "continuous")], state=False))
add(acc("$percentile", "ranks", NUMS, [{"$percentile": {"input": "$v", "p": p, "method": m}} for p in ([0], [1], [0.5], [0, 0.5, 1], [0.9, 0.1], [0.33333], [Dec("0.5")], [L(1)], [], [2], [-0.1], ["x"], 0.5, None, ["$v"], {"$concatArrays": [[0.5], [0.9]]}) for m in ("approximate", "discrete", "continuous")]),
    case(AC, "$percentile", "with let variables", {"c": NUMS}, [maybe(group({"$percentile": {"input": "$v", "p": "$$ps", "method": "approximate"}}, let={"ps": [0.5, 0.9]})), maybe(group({"$percentile": {"input": "$v", "p": ["$$q"], "method": "approximate"}}, let={"q": 0.5}))], state=False))
js = lambda **k: {"$accumulator": {"init": "function() { return {n: 0, s: 0} }", "accumulate": "function(s, v) { return {n: s.n + 1, s: s.s + (v || 0)} }", "accumulateArgs": ["$w"], "merge": "function(a, b) { return {n: a.n + b.n, s: a.s + b.s} }", "finalize": "function(s) { return s.n ? s.s / s.n : null }", "lang": "js", **k}}
nofinal = js(); del nofinal["$accumulator"]["finalize"]
add(broken("$accumulator", {"c": G}, js(), group, area=AC, state=False, fields=True), places("$accumulator", js()), acc("$accumulator", "arguments and results", G, [js(), nofinal, js(initArgs=["$g"], init="function(k) { return {k: k, n: 0, s: 0} }", accumulate="function(s, v) { s.n++; return s }", finalize="function(s) { return s }"), js(accumulateArgs=["$v", "$w"], accumulate="function(s, a, b) { s.n += b || 0; return s }"), js(accumulateArgs=[]), js(finalize="function(s) { return undefined }"), js(finalize="function(s) { return [s.n, 1.5, 'x', null] }"),
        js(init="function() { return [] }", accumulate="function(s, v) { s.push(v); return s }", merge="function(a, b) { return a.concat(b) }", finalize="function(s) { return s.length }"), js(init="function() { return 0 }", accumulate="(s, v) => s + (v || 0)", merge="(a, b) => a + b", finalize="s => s"), js(accumulateArgs="$a", accumulate="function(s, ...r) { s.n += r.length; return s }")]),
    acc("$accumulator", "errors", G, [js(init="function() { throw new Error('x') }"), js(accumulate="function() { return y }"), js(init="("), js(lang="python"), js(accumulateArgs=5), js(finalize="function() { throw 1 }"), js(merge="function() { return z }")]))
