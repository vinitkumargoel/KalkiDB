"""Operators on text, patterns and hashes: every type in every argument, constant and from a field, and in a $group,
where MongoDB's other engine words its errors differently."""
import datetime, itertools
from bson import Binary, Code, Decimal128, Int64, MaxKey, MinKey, ObjectId, Timestamp
from bson.regex import Regex as R
L = lambda x: {"$literal": x}
NAN, INF = float("nan"), float("inf")
VALUES = [None, True, 0, 1, 2, -1, Int64(3), Int64(2**40), 1.0, 1.5, -2.7, 1e30, NAN, INF, -0.0, 123456789.0, Decimal128("1"), Decimal128("1.5"), Decimal128("2.50"), Decimal128("NaN"), Decimal128("1E+40"),
          "", "a", "abc", "ABC", "zé日😀", "a\0b", "  x\t", {}, {"a": 1}, [], ["a"], [1, "b"], Binary(b"ab"), Binary(b"ab", 2), Binary(b"0123456789abcdef", 4), ObjectId("0123456789ab0123456789ab"),
          datetime.datetime(2024, 2, 29, 13, 45, 30, 123000), datetime.datetime(1, 1, 1), R("b"), R("B", "i"), R("(", ""), Code("abc"), Timestamp(1700000000, 3), Timestamp(0, 0), MinKey(), MaxKey()]
TEXTS = ["Hello World", "", " ", "crème brûlée", "日本語テキスト", "😀 smile 😀", "a\0b\0", "ÀÉß ab", "aaaaaa", "a.b.c", "x" * 300, "é" * 100 + "x" * 100, "ab" * 60, "line1\nline2\r\nl", "\u2003\u00a0pad\t\n"]
DATA = {"v": [{"_id": i, "v": v} for i, v in enumerate(VALUES)] + [{"_id": 99}],
        "t": [{"_id": i, "s": s, "n": None, "i": 1, "l": "l", "a": [1], "o": "i"} for i, s in enumerate(TEXTS)]}
CASES = []
def one(e, coll="t"):
    CASES.append((coll, [{"$sort": {"_id": 1}}, {"$project": {"r": e}}]))
def group(e, m={}):
    CASES.append(("v", [{"$match": m}, {"$sort": {"_id": 1}}, {"$group": {"_id": None, "r": {"$push": e}}}]))
IDS = [d["_id"] for d in DATA["v"]]
def every(f, more=()):
    """Every value in one argument: from a field, one document at a time so that an error hides nothing, and constant."""
    for i in IDS:
        CASES.append(("v", [{"$match": {"_id": i}}, {"$project": {"r": f("$v")}}]))
    for v in VALUES:
        one(f(L(v)))
named = lambda op, *k: lambda *v: {op: dict(zip(k, v))}

for op in ("$toLower", "$toUpper", "$strLenCP", "$strLenBytes", "$binarySize", "$bsonSize", "$toHashedIndexKey"):
    every(lambda x: {op: x}); every(lambda x: {op: [x]})
    for a in ([], ["a", "b"], "$s", ["$s"], {"$concat": ["$s", "É"]}, "$$ROOT", "$$REMOVE", {"a": "$s"}): one({op: a})
for op, args in (("$concat", ["a", "b"]), ("$split", ["abcb", "b"]), ("$strcasecmp", ["abc", "ABD"]), ("$indexOfCP", ["éabcb", "b", 1, 5]), ("$indexOfBytes", ["éabcb", "b", 1, 5]), ("$substr", ["abcd", 1, 2]), ("$substrBytes", ["abcd", 1, 2]), ("$substrCP", ["éabc", 1, 2])):
    for k in range(len(args)):
        every(lambda x: {op: args[:k] + [x] + args[k + 1:]})
        every(lambda x: {op: ["$v"] + args[1:k] + [x] + args[k + 1:]}) if k else None
    for n in range(6): one({op: (args * 3)[:n]})
    one({op: "x"}); one({op: None})
for op, keys, args in (("$trim", ("input", "chars"), ("abcba", "ab")), ("$ltrim", ("input", "chars"), ("abcba", "ab")), ("$rtrim", ("input", "chars"), ("abcba", "ab")),
                       ("$replaceOne", ("input", "find", "replacement"), ("abcb", "b", "x")), ("$replaceAll", ("input", "find", "replacement"), ("abcb", "b", "x")),
                       ("$regexMatch", ("input", "regex", "options"), ("abc", "B", "i")), ("$regexFind", ("input", "regex", "options"), ("abc", "B", "i")), ("$regexFindAll", ("input", "regex", "options"), ("abc", "B", "i")),
                       ("$hash", ("input", "algorithm"), ("abc", "md5")), ("$hexHash", ("input", "algorithm"), ("abc", "xxh64"))):
    f = named(op, *keys)
    for k in range(len(args)):
        every(lambda x: f(*args[:k], x, *args[k + 1:]))
    every(lambda x: {op: {keys[0]: x}})
    for n in range(len(keys) + 1):
        for some in itertools.combinations(range(len(keys)), n):
            d = {keys[i]: args[i] for i in some}
            one({op: d}); one({op: {**d, "zz": 1}}); one({op: {"zz": 1, **d}}); one({op: {**d, "zz": {"$bad": 1}}})
    for x in ("a", 1, None, [], [1], ["a", "b"], "$s"): one({op: x})
    for v in itertools.product(("$n", "$i", "$l", "$a", "$none"), repeat=len(keys)): one(f(*v))

# null first, or an error first
BAD = {"$toLower": "$a"}
for a in (["$n", BAD], ["$i", BAD], ["$s", "$n", BAD], [BAD, "$n"], [1, "$n"], ["$s", 1, None], ["$s", None, 1], ["$s", 1], ["$s", "a", 1], ["a", "b", 5, "$s"], ["$s", "a", {"$concat": [5, "$s"]}], ["$s", 5, {"$concat": ["$s", "a"]}],
          ["$s", 5, {"$concat": ["a", "$s"]}], [{"$concat": ["$s", "a"]}, 5], [5, None, "$s"], [None, 5, "$s"], ["$n", "a", 5], ["$s", {"$concat": ["$n", "x"]}, "y"], [{"$toUpper": "$s"}, "-", {"$substrCP": ["$s", 1, 4]}, {"$trim": {"input": "$s"}}],
          [{"$toUpper": "$n"}, {"$trim": {"input": "$n"}}, "x"], ["$s"] * 20, [{"$toLower": {"$concat": ["$s", "ÀB", "$s"]}}], [{"$toLower": {"$concat": ["$s", "$n"]}}, "x"]):
    one({"$concat": a}); one({"$toUpper": {"$concat": a}})
for op in ("$split", "$strcasecmp", "$indexOfCP", "$indexOfBytes"):
    for a in (["$n", BAD], ["$i", BAD], [BAD, "$n"], ["$s", 5]): one({op: a})
for op in ("$indexOfCP", "$indexOfBytes", "$substrCP", "$substr"):
    for a in (["$n", 5, BAD], ["$s", "$s", BAD], ["$s", BAD, 1], ["$a", "$s", BAD], ["$s", "x", "$s"], ["$n", "$n", "$n"]): one({op: a})
for x, y in (("$n", BAD), ("$i", BAD), ("$i", "$n"), (BAD, "$n")):
    one({"$trim": {"input": x, "chars": y}}); one({"$hash": {"input": x, "algorithm": y}}); one({"$regexFind": {"input": x, "regex": y}}); one({"$regexFind": {"input": x, "regex": "l", "options": y}})
    one({"$replaceOne": {"input": x, "find": y, "replacement": "$i"}}); one({"$replaceOne": {"input": x, "find": "l", "replacement": y}})

# places in a text
for op in ("$substr", "$substrBytes", "$substrCP"):
    for s in ("$s", "aé日😀z"):
        for i, n in itertools.product((0, 1, 2, 3, 6, 10, 11, 12, 99, 101, 299, 300, 1000), (0, 1, 2, 3, 7, 100, 1000)):
            CASES.append(("t", [{"$match": {"_id": {"$in": [0, 1, 8, 10]}}}, {"$sort": {"_id": 1}}, {"$project": {"r": {op: [s, i, n]}}}]))
    for i in (0, 1, 3, 5, 50, 99, 101, 150):
        for d in range(len(TEXTS)): CASES.append(("t", [{"$match": {"_id": d}}, {"$project": {"r": {op: ["$s", i, 2]}}}]))
for op in ("$indexOfCP", "$indexOfBytes"):
    for w in ("", "l", "a", "ab", "日", "本語", "x", "\0", "World", "lée", "$s", "aaaaaaa", "b" + "ab" * 30, "😀"):
        for r in ([], [0], [1], [5], [11], [12], [100], [150], [0, 0], [0, 1], [0, 3], [2, 5], [5, 2], [0, 1000], [100, 101], [1, 11]): one({op: ["$s", w] + r})
for c in ("", " ", "a", "日ト", "H d", "\0ab", "é", "xé", "$s", "$l", "abcdefghijklmnopqrstuvwxyzèûéHW ", "😀 "):
    for op in ("$trim", "$ltrim", "$rtrim"): one({op: {"input": "$s", "chars": c}})
SPACES = "".join(map(chr, [*range(0, 40), 0x85, 0xa0, 0x1680, 0x180e, *range(0x2000, 0x2010), 0x2028, 0x2029, 0x202f, 0x205f, 0x3000, 0xfeff]))
for c in SPACES:
    for op in ("$trim", "$ltrim", "$rtrim"): one({op: {"input": c + "a" + c}})
one({"$trim": {"input": "$s"}}); one({"$ltrim": {"input": "$s"}}); one({"$rtrim": {"input": "$s"}})

# patterns
RX = [("l", ""), ("L", "i"), ("^H", ""), ("o$", ""), ("e$", "m"), ("^l", "m"), ("", ""), ("a*", ""), ("a*?", ""), ("x*", ""), ("(a)|(b)", ""), ("(a)(x)?", ""), ("\\s", ""), ("[^a-z]+", ""), ("$", ""), ("^", ""), ("^", "m"), ("$", "m"), ("\\b", ""), ("(?=l)", ""), ("(?<=l)", ""), (".", ""), (".", "s"),
      ("ab(?=a)", ""), ("aaa", ""), ("a+b", ""), ("line\\d", ""), ("World|Hello", ""), ("l\\Ko", ""), ("(?i)hello", ""), ("wor ld # c", "ix"), ("日", ""), ("é+", ""), ("(é)", "i"), ("(", ""), ("[", ""), ("a**", ""), ("x{0}", ""), ("(*FAIL)", ""), ("smile", ""), ("sm.le", ""), ("a\\.b", ""), ("\\Qa.b\\E", ""), ("H.*o", ""), ("lin[e]", ""), ("(?:ab)+$", "")]
for r, o in RX:
    for op in ("$regexMatch", "$regexFind", "$regexFindAll"):
        one({op: {"input": "$s", "regex": r, "options": o}}); one({op: {"input": "$s", "regex": R(r, o)}})
        one({op: {"input": "$s", "regex": {"$concat": [r, {"$substrCP": ["$l", 0, 0]}]}, "options": o}})
    one({"$split": ["$s", R(r, o)]})
    for t in ("-", "", "$1\\1$0", "$l"):
        one({"$replaceOne": {"input": "$s", "find": R(r, o), "replacement": t}}); one({"$replaceAll": {"input": "$s", "find": R(r, o), "replacement": t}})
for w in ("l", " ", "a", "aa", "ab", ".", "\0", "é", "日本", "xyz", "Hello World", "$s", "$l", "x" * 99):
    one({"$split": ["$s", w]})
    for op in ("$replaceOne", "$replaceAll"):
        for t in ("", "-", w, "$s"): one({op: {"input": "$s", "find": w, "replacement": t}})
for op in ("$replaceOne", "$replaceAll"):
    for s in ("", "abc"):
        for t in ("", "-", "--"): one({op: {"input": s, "find": "", "replacement": t}})
for o in ("i", "m", "s", "x", "u", "imsxu", "ii", "z", "iz", "zi", "l", "I", " ", "i\0", "\0"):
    for p in ("L", "(", "a\0"):
        one({"$regexFind": {"input": "$s", "regex": p, "options": o}}); one({"$regexMatch": {"input": "$n", "regex": p, "options": o}})
for f in ("l", "u", "il", "i"):
    for x in ("$s", "$n", "abc"):
        one({"$split": [x, R("l", f)]}); one({"$replaceOne": {"input": x, "find": R("l", f), "replacement": "x"}}); one({"$regexFind": {"input": x, "regex": R("l", f)}}); one({"$regexFind": {"input": x, "regex": R("l", f), "options": "i"}})
for p in ("(", "a\0b", 5, "l"):  # wrong, but not reached
    one({"$ifNull": ["$i", {"$regexMatch": {"input": "$s", "regex": p}}]}); one({"$cond": [True, 1, {"$regexMatch": {"input": 5, "regex": p}}]}); one({"$ifNull": ["$i", {"$replaceOne": {"input": "a", "find": p, "replacement": 7}}]})

# hashes
for a in ("md5", "sha256", "xxh64", "MD5", "", "sha1"):
    for op in ("$hash", "$hexHash"):
        one({op: {"input": "$s", "algorithm": a}}); one({op: {"input": Binary(b"\0\xff"), "algorithm": a}})
for n in range(0, 140): one({"$hexHash": {"input": "0123456789abcdefg"[n % 7:] * 9 + "x" * n, "algorithm": "xxh64" if n % 2 else "md5"}})
for v in (2.0**63, -2.0**63, 9223372036854774784.0, Int64(2**63 - 1), Int64(-2**63), Decimal128("9223372036854775807"), Decimal128("9223372036854775808"), Decimal128("-9223372036854775809"), Decimal128("0.5"), Decimal128("-1.5"), Decimal128("Infinity"), Decimal128("-Infinity"),
          {"a": {"b": [1, {"c": None}]}}, [[]], [[1], {}], {"": 1}, R("", "")): one({"$toHashedIndexKey": L(v)})
one({"$toHashedIndexKey": {"a": "$s", "b": ["$i", "$none"]}}); one({"$toHashedIndexKey": ["$s", "$i"]})

# operators for encrypted text
for op, k in (("$encStrStartsWith", "prefix"), ("$encStrEndsWith", "suffix"), ("$encStrContains", "substring"), ("$encStrNormalizedEq", "string")):
    for x in ({}, {"input": "$s"}, {k: "a"}, {"input": "$s", k: "a"}, {"input": "$s", k: "a", "x": 1}, {"input": "$s", k: 5}, {"input": 5, k: "a"}, {"input": "$s", k: "$s"}, {"input": "$s", k: ""}, {"input": "$s", k: None}, {"input": "$s", k: Binary(b"\0", 6)}, {"input": "$s", k: Binary(b"a")},
              {"input": "$s.a", k: 5}, "a", 5, [], [1], None): one({op: x})

# in a $group the words are others
for i in IDS:
    m = {"_id": i}
    for e in ({"$concat": ["$v", "a"]}, {"$toLower": "$v"}, {"$toUpper": ["$v"]}, {"$strcasecmp": ["$v", "a"]}, {"$strLenCP": "$v"}, {"$strLenBytes": "$v"}, {"$split": ["$v", "a"]}, {"$split": ["a", "$v"]}, {"$substrCP": ["$v", 0, 1]}, {"$substr": ["$v", 0, 1]},
              {"$indexOfCP": ["$v", "a"]}, {"$indexOfCP": ["abc", "$v"]}, {"$indexOfBytes": ["abc", "b", "$v"]}, {"$indexOfCP": ["abc", "b", 0, "$v"]}, {"$trim": {"input": "$v"}}, {"$rtrim": {"input": "abc", "chars": "$v"}}, {"$regexMatch": {"input": "$v", "regex": "a"}}, {"$regexFind": {"input": "abc", "regex": "$v"}},
              {"$regexFindAll": {"input": "abc", "regex": "a", "options": "$v"}}, {"$replaceOne": {"input": "$v", "find": "a", "replacement": "b"}}, {"$bsonSize": "$v"}, {"$binarySize": "$v"}, {"$hash": {"input": "$v", "algorithm": "md5"}}, {"$toHashedIndexKey": "$v"}): group(e, m)
# also before a $count, which is a $group (42 is code, which only MongoDB's older engine takes for a text, and we always)
for e in ({"$substr": ["$v", 1, 3]}, {"$strLenCP": "$v"}, {"$concat": ["$v", "a"]}, {"$indexOfCP": ["$v", "a"]}):
    for i in set(IDS) - {42}: CASES.append(("v", [{"$match": {"_id": i, "$expr": {"$ne": [e, 5]}}}, {"$count": "n"}]))
