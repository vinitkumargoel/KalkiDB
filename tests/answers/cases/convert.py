"""Conversions: every type to every type, with every base, format, byte order and subtype; numbers and texts at the limits; the short forms; $type and new values."""
import datetime, os, random
from bson import Binary as B, Code, DatetimeMS, Decimal128 as Dec, Int64 as L, MaxKey, MinKey, ObjectId, Regex, Timestamp
R = random.Random(5)
D = datetime.datetime
NAN, INF = float("nan"), float("inf")
A = D(2024, 1, 31, 13, 45, 30, 123000)
TYPES = [None, 0, 5, -5, 200, 2**31 - 1, -2**31, L(0), L(7), L(2**31), L(-2**31), L(2**53 + 1), L(2**63 - 1), L(-2**63), 0.0, -0.0, 1.0, 1.5, -1.5, 0.1, 1e16, 1e300, 5e-324, 2147483647.5, 2147483648.0, -2147483648.9, 9.3e18, -9.223372036854775808e18, NAN, INF, -INF,
    Dec("0"), Dec("-0"), Dec("1"), Dec("1.0"), Dec("1.5"), Dec("-1.5"), Dec("2147483647.9"), Dec("2147483648"), Dec("9223372036854775807.5"), Dec("9223372036854775808"), Dec("1E+3"), Dec("1E+400"), Dec("1E-400"), Dec("0E-500"), Dec("NaN"), Dec("Infinity"), Dec("-Infinity"),
    "", "x", "5", "1.5", "true", "[1,2]", '{"a":1}', "2024-01-31", "65e08a5a0000000000000000", "01234567-89ab-cdef-0123-456789abcdef", "YWJj", "61", True, False, [], [1], [5, 200], [1.5, 2], [True], ["x"], {}, {"a": 1}, {"a": [1, {"b": "c"}]},
    A, D(1969, 12, 31, 23, 59, 59, 999000), DatetimeMS(2**62), ObjectId("65ba4e5a0000000000000000"), ObjectId("f5ba4e5a0000000000000000"), Timestamp(1700000000, 5), Timestamp(4000000000, 5),
    B(b""), B(b"a"), B(b"ab"), B(b"abc"), B(b"\x01\x02\x03\xff"), B(bytes(range(8))), B(b"\xff\xfe"), B(bytes(range(16)), 4), B(b"ab", 4), B(bytes(16), 5), B(b"ab", 128), B(b"\x03\x00\x01\xff", 9), B(b"\x27\x00\x00\x00\x80\x3f", 9), B(b"\x10\x03\xf0", 9),
    Regex("a/b", "im"), Code("x"), MinKey(), MaxKey()]
TO = ["double", "string", "object", "array", "binData", "undefined", "objectId", "bool", "date", "null", "regex", "dbPointer", "javascript", "symbol", "javascriptWithScope", "int", "timestamp", "long", "decimal", "minKey", "maxKey", "missing"]
SHORT = ["$toString", "$toInt", "$toLong", "$toDouble", "$toDecimal", "$toBool", "$toDate", "$toObjectId", "$toUUID", "$toArray", "$toObject"]
INTS = ["", "0", "-0", "+0", "5", "+5", "-5", "--5", "+-5", "-", "+", " 5", "5 ", "5.0", "5.", "1e3", "007", "0x1A", "0X1f", "0x", "-0x1A", "+0x1A", "-0x", "-0xg", "-0X5", "+-0x5", "-0x-5", "0b1", "-0b1", "-0o7", "0o7", "2147483647", "2147483648", "-2147483648", "-2147483649", "9223372036854775807", "9223372036854775808", "-9223372036854775808", "-9223372036854775809", "9" * 30, "9" * 30 + "x", "9999999999x", "é", "5\0", "5\x005", "٣", "ff", "FF", "-ff", "101", "zz", "8", "7fffffffffffffff", "8000000000000000", "-8000000000000000", "80000000", "-80000000", "1_0", "nan", "true"]
REALS = INTS + [".5", "-.5", "+.5", ".", "-.", "1.", "1.5.5", "1e", "1e+", "1e5", "1E5", "1e+5", "1e-5", "1e5x", "1e5.5", "e5", ".e5", "1.e5", "1e400", "-1e400", "1e400x", "1e-400", "0e400", "0e-400", "0e9999999999999", "1e-310", "5e-324", "4e-324", "2.4703282292062327e-324", "2.4703282292062328e-324", "1.7976931348623157e308", "1.7976931348623159e308", "1e0000000005", "1e99999999999", "1e-99999999999", "0e-99999999999", "1e+-5", "1,5", "1d", "1f",
    "inf", "INF", "+inf", "-inf", "+-inf", "infinity", "Infinity", "-Infinity", "infi", "infinityx", "in", "i", "nan", "NaN", "-nan", "+nan", "nan()", "nan(5)", "nan(a_1)", "nan(5)x", "nan(", "nan(-)", "snan", "NaN5", "+0x1A", "-0x1A", "+0x1.8p1", "+0x.8", "+0x1.", "+0x.", "+0x", "+0xg", "-0x1p-2", "-0x1p", "-0x1p+", "+0x1.fffffffffffff8p0", "+0x1.fffffffffffff7p0", "+0xfffffffffffffffffffff", "+0x1p1024", "+0x1p-1074", "+0x0p99999", "+0x0.0000000000000000000001", "+-0x1", "++1", "\t1", "\n1", "\v1", "\f1", "\r1", "\u00a01", "1\n",
    "1" * 40, "0." + "0" * 40 + "1", "1" * 33 + "29", "1" * 33 + "25E-20", "0.000" + "1" * 33 + "999", "-" + "9" * 40, "1" * 33 + "29E-6180", "1." + "1" * 40, "123456789012345678901234567890.1234567890", "9.9999999999999999999999999999999999E6144", "1E6144", "1E6145", "10E6144", "1E-6176", "1E-6177", "10E-6177", "15E-6177", "1.5E-6176", "0.1E-6175", "1.23E-6170", "1.2345678901234567890123456789012345E-6143", "1.2345678901234567890123456789012345E-6144", "0E6145", "0E-6177", "0E9999"]
DATES = ["2024-01-31T13:45:30.123Z", "2024-01-31T13:45:30Z", "2024-01-31 13:45", "2024", "20240131", "x", "", " ", "2024-02-30", "2024-13-01", "2024-01-31T13:45:30+05:30", "2024-01-31 UTC", "2024-01-31 Europe/Paris", "0001-01-01", "9999-12-31", "1960-05-05", "2024-01-31\0", "now", "tomorrow", "2024-01-31T25:00:00Z"]
OIDS = ["65E08a5a0000000000000000", "65e08a5a000000000000000", "65e08a5a00000000000000000", "65e08a5a000000000000000g", "g5e08a5a0000000000000000", "x", "", " 5e08a5a0000000000000000", "65e08a5a\0000000000000000"]
BINS = ["YQ==", "YQ=", "YQ", "YR==", "YWJ=", "YWI=", "=YQ=", "Y===", "====", "=", "==", "YQ==YQ==", "YW Jj", "YWJj\n", "YW-_", "YW+/", "", "YWéa", "a", "YWJjY", "YQ=a", "_w", "_w==", "_w=", "/w==", "YWJj==", "YWJj=", "YWJj====", "0", "00", "0g", "g0", "é", "aAfF", "0 ", "0x00", "61626364656667686162636465666768",
    "0123456789abcdef0123456789abcdef", "01234567-89AB-cdef-0123-456789abcdef", "01234567-89ab-cdef-0123-456789abcdeg", "01234567-89ab-cdef-0123456789abcdef", "{01234567-89ab-cdef-0123-456789abcdef}", "0123456-789ab-cdef-0123-456789abcdef", "0123456789abcdef", "\0", "日本"]
JSON = ["[]", "{}", " [ 1 , 2 ]\r\n\t", "[1,]", "[,1]", "[", "]", "{", "}", "[1", "[1 2]", "[1]]", "[[1]", "{}{}", "[] x", "[]\0", "[1\0]", "[]\0x", "\ufeff[1]", "\ufeff\ufeff[1]", " \ufeff[1]", "\ufeff", "", " ", "null", "nul", "nulll", "null x", "true", "false", "5", "5 5", "-", "01", '"x"', '"x', '"', "x", "é", "/*x*/[]", "[null,true,false,\"\"]", "[TRUE]", "[NaN]", "[Infinity]", "[-Infinity]",
    "[0,-0,-0.0,0.0,1.0,1.50,1e5,1E+2,1e-2,-5]", "[2147483647,2147483648,-2147483648,-2147483649]", "[9223372036854775807,9223372036854775808,-9223372036854775808,-9223372036854775809,123456789012345678901234]", "[1e400]", "[-1e400]", "[1e-400]", "[01]", "[-01]", "[.5]", "[5.]", "[+5]", "[--5]", "[1e]", "[1e+]", "[-]", "[0x5]", "[1.5.5]", "[1e5.5]",
    '["\\"\\\\\\/\\b\\f\\n\\r\\t"]', '["\\u00e9\\u65e5\\ud83d\\ude00"]', '["\\ud83d"]', '["\\ude00"]', '["\\ud83d\\u0041"]', '["\\ud83dx"]', '["\\ud83d\\ud83d"]', '["\\u12"]', '["\\u12g4"]', '["\\x"]', '["\\"]', '["a\nb"]', '["\x7f"]', '["\x01"]', '["\\u0000"]', '["crème 日本 😀"]', "['x']",
    '{"a":1}', '{"a":1,"b":{"c":[1,{"d":null}]}}', '{"a":1,"b":2,"a":3}', '{"a":{"x":1,"x":2},"b":1,"a":{"y":1}}', '{"a":1,}', '{,}', '{"a"}', '{"a":}', '{"a" 1}', '{"a":1 "b":2}', '{a:1}', "{'a':1}", '{1:2}', '{"":1}', '{"a.b":1,"$c":2}', '{"$oid":"65e08a5a0000000000000000"}', '{"a\\u0000b":1}', '{"a\\u0000b":', '{"\\u00e9":1}', '{"a":1}}', '{"a":"\\', *["[" * n + "]" * n for n in (50, 170, 201, 400)], *['{"a":' * n + "1" + "}" * n for n in (170, 201)], "[" * 5000]
def lit(v): return {"$literal": v}
def one(e, i=0, c="t"): return (c, [{"$match": {"_id": i}}, {"$project": {"_id": 0, "r": e}}])
def all_(e, c="t"): return (c, [{"$sort": {"_id": 1}}, {"$project": {"r": e}}])
def conv(x, to, **k): return {"$convert": {"input": x, "to": to, **k}}
def safe(e, **k): return {"$convert": {**e["$convert"], "onError": "failed", **k}}
TEXTS = [*dict.fromkeys(REALS + DATES + OIDS + BINS + JSON)]
DATA = {"t": [{"_id": i, "v": v} for i, v in enumerate(TYPES)] + [{"_id": 999}], "s": [{"_id": i, "v": s} for i, s in enumerate(TEXTS)], "o": [{"_id": i, "t": t} for i, t in enumerate(TO)]}
CASES = [one({op: "$v"}, i) for op in [*SHORT, "$type", "$subtype", "$tsSecond", "$tsIncrement"] for i in [*range(len(TYPES)), 999]]
CASES += [one({op: lit(v)}) for op in [*SHORT, "$type", "$subtype", "$tsSecond", "$tsIncrement"] for v in TYPES]
CASES += [one({op: v}) for op in [*SHORT, "$type", "$subtype", "$tsSecond", "$tsIncrement"] for v in ([], [1, 2], ["$v", 1, 2], [[]], [["$v"]], {}, {"a": "$zz"}, "$zz", "$$NOW.x", {"$nope": 1}, {"$divide": [1, 0]}, {"$divide": [1, "$v"]})]
# every type to every type
for to in TO:
    CASES += [one(conv("$v", to), i) for i in [*range(len(TYPES)), 999]] + [all_(safe(conv("$v", to), onNull="none")), all_(safe(conv("$v", to, format="auto"), onNull="none"))]
CASES += [one(conv("$v", "string", format=f), i) for f in ("base64", "base64url", "hex", "utf8", "uuid", "auto") for i, v in enumerate(TYPES) if isinstance(v, bytes)]
CASES += [one(conv("$v", {"type": "binData", "subtype": s}, format=f), i) for f in ("hex", "utf8", "uuid") for s in (0, 4, 5, 9, 128) for i in range(0, len(TYPES), 1)]
CASES += [one(conv("$v", to, byteOrder=o), i) for to in ("int", "long", "double", "binData", "array") for o in ("little", "big") for i, v in enumerate(TYPES) if isinstance(v, (bytes, int, float, list, L))]
CASES += [one(conv("$v", to, base=b), i) for to in ("string", "int", "long", "double", "decimal", "bool", "date") for b in (2, 8, 10, 16) for i in range(len(TYPES))]
# texts
CASES += [(("s", [{"$match": {"_id": i}}, {"$project": {"_id": 0, "r": {op: "$v"}}}])) for op, l in [("$toInt", INTS), ("$toLong", REALS), ("$toDouble", REALS), ("$toDecimal", REALS), ("$toDate", DATES), ("$toObjectId", OIDS), ("$toUUID", BINS), ("$toArray", JSON), ("$toObject", JSON)] for i, s in enumerate(TEXTS) if s in l]
CASES += [one(conv(s, to, base=b), 0) for s in INTS for to in ("int", "long") for b in (2, 8, 10, 16)] + [one(conv(s, to, base=16), 0) for s in INTS for to in ("double", "decimal", "bool", "string", "date")]
CASES += [one(conv(s, {"type": "binData", "subtype": t}, format=f), 0) for s in BINS for f in ("base64", "base64url", "hex", "utf8", "uuid", "auto") for t in (0, 4, 5)]
CASES += [all_({"$bsonSize": {"a": {"$convert": {"input": "$v", "to": to, "onError": -1}}}}, "s") for to in ("array", "object")]
CASES += [one({"$objectToArray": {"$toObject": s}}) for s in JSON if s.startswith("{")]
CASES += [one({"$bsonSize": {"a": {"$toArray": "[" * n + "]" * n}}}) for n in (199, 200, 201)] + [one({"$bsonSize": {"$toObject": '{"a":' * n + "1" + "}" * n}}) for n in (199, 200, 201)]
# arrays as vectors and back
VECS = [[0], [1], [0, 1], [2], [1.0], [1.0, 0.0], [1, 1.0], [1, True], [True, 2], [2, True], [True, 1.5], [1.5, True], [True, "x"], [True, None], [300, True], [True, 300], [1, 300], [1.5, 300], [1.5, "x"], [1, "x"], ["x", 300], [300, "x"], [1, L(1)], [1, Dec("1")], [127, -128], [127.0, -128.0], [128.0], [-129.0], [-129], [1, 1.5], [1.5, 1], [-0.0], [NAN], [INF], [1e300], [0.1], [1e-50], [True] * 7, [True] * 8, [True, False] * 9, [1, 0] * 20, [2] * 20, [[1]], [{}], [None], [A], [2, 1.5, 0], [0, 2, 1]]
CASES += [one(conv(lit(v), "binData", byteOrder=o)) for v in VECS for o in ("little", "big")] + [one(conv(lit(v), {"type": "binData", "subtype": s})) for v in [*VECS[:3], [2], [1.5], [1.5, 1, 2], []] for s in (0, 2, 3, 4, 5, 6, 7, 9, 10, "x", None)] + [one(conv(lit(v), {"type": "binData", "subtype": s}, format="base64")) for v in ("?", "YWJj", "YWJjZGVmZ2hpamtsbW5vcA==", B(b"a"), B(b"a", 128), {"a": 1}, L(1), 1.5, A) for s in (0, 2, 3, 5, 6, 7, 10, "x")]
RAW = [b"", b"\x03", b"\x99", b"\x99\x00", b"\x99\x09", b"\x03\x00", b"\x03\x01", b"\x03\x01\x01", b"\x03\x00\x80\x7f", b"\x10\x00", b"\x10\x07", b"\x10\x08", b"\x10\x08\xff", b"\x10\x00\xa5", b"\x10\x07\x80", b"\x10\x03\xff\xff", b"\x27\x00", b"\x27\x01", b"\x27\x00\x01", b"\x27\x00\x00\x00\x80\x7f\x00\x00\xc0\x7f\xcd\xcc\xcc\x3d"]
CASES += [one(conv(B(b, 9), to, byteOrder=o, onError="e")) for b in RAW for to in ("array",) for o in ("little", "big")] + [one({"$toArray": B(b, s)}) for b in RAW[:8] for s in (0, 9)]
# the arguments themselves
BADTO = [*TYPES, "Int", "number", "str", 20, -1, -2, 127, 255, 16.0, L(16), Dec("16"), 1.5, Dec("1.5"), 1e10, L(2**40), ["int"], {"type": None}, {"type": "int"}, {"type": 16.0}, {"type": "x"}, {"type": True}, {"type": ["int"]}, {"type": "int", "subtype": "x"}, {"type": "int", "x": 1}, {"subtype": 0}]
CASES += [one(conv(x, lit(to), **k)) for to in BADTO for x, k in ((5, {}), (None, {}), (None, {"onNull": "n"}), ("$v", {}), (5, {"onError": "e"}))]
CASES += [one(conv(x, lit({"type": "binData", "subtype": s}), **k)) for s in [*TYPES, 1, 2, 3, 4, 6, 7, 8, 9, 10, 127, 128, 255, 256, -1, 5.0, L(5), Dec("5")] for x, k in ((5, {}), ("YWJj", {"format": "base64"}), ("x", {}), (True, {}), (None, {}), (5, {"onError": "e"}))]
for name in ("base", "format", "byteOrder"):
    CASES += [one(conv(x, to, **{name: lit(v)})) for v in [*TYPES, 2, 8, 10, 16, 16.0, L(2), Dec("2"), 7, -2, "Hex", "BIG", "base64 "] for x, to in ((5, "int"), ("5", "int"), (None, "int"), (5, "string"))]
    CASES += [one(conv("5", "int", **{name: "$v"}, onError="e"), i) for i in range(0, len(TYPES), 3)]
WRONG = {"to": "x", "base": 5, "format": 5, "byteOrder": 5}
CASES += [one({"$convert": {"input": x, "to": "binData", "format": "hex", **{k: WRONG[k] for k in (a, b)}}}) for a in WRONG for b in WRONG for x in ("61", None, True)]
CASES += [one({"$convert": {"input": x, "to": {"type": "binData", "subtype": s}, **{k: WRONG[k]}}}) for k in WRONG for x in ("61", None, True, 5) for s in ("x", 2, 6)]
CASES += [("o", [{"$sort": {"_id": 1}}, {"$project": {"r": {"$convert": {"input": x, "to": to, "onError": "failed", "format": "auto"}}}}]) for x in ("5", 5, 1.5, A) for to in ("$t", {"type": "$t"}, {"type": "$t", "subtype": "$zz"}, "$zz", {"$indexOfArray": [TO, "$t"]})]
CASES += [one({"$convert": a}) for a in (5, "x", None, [], [{}], {}, "$v", {"input": 1}, {"to": "int"}, {"input": 1, "to": "int", "x": 1}, {"x": 1}, {"onError": 1}, {"$literal": 1}, {"input": 1, "to": {"$literal": "int"}})]
# onError and onNull are only worked out when needed
FAIL = {"$divide": [1, "$v"]}
CASES += [one({"$convert": {"input": x, "to": "int", **k}}, 1) for x in ("$v", "x", None, "$zz", lit("5")) for k in ({"onError": FAIL}, {"onNull": FAIL}, {"onError": {"$divide": [1, 0]}}, {"onNull": {"$divide": [1, 0]}}, {"onError": "$zz"}, {"onNull": "$zz"}, {"onError": "$_id", "onNull": "$v"}, {"onError": None, "onNull": None}, {"onNull": {"a": "$_id"}, "onError": ["$_id"]})]
# text of nested values
NESTED = [{"a": None, "b": L(5), "c": 1.0, "d": Dec("1.0"), "e": '"\\/\b\f\n\r\t\x01\x1f\x7f\x80é\u2028', "f": B(b"abc"), "g": B(bytes(16), 4), "h": {}, "i": [], "j": NAN, "k": -INF, "l": -0.0, "m": Dec("NaN"), "n": Dec("-Infinity"), "o": Dec("1E+400"), "p": True}, {"d": A, "o": ObjectId("65ba4e5a0000000000000000"), "r": Regex('a"\\', "x"), "t": Timestamp(1, 2), "c": Code('x"\n'), "m": MinKey(), "M": MaxKey()}, {'a"\n': 1, "": 2, "é": 3}, [[[]]], [1e16, 1e-5, 1e15, 0.1, 1e21, 5e-324], [DatetimeMS(253402300800000)], [DatetimeMS(-62135596800001)], [DatetimeMS(-62167219200001)], {"a": "\0"}]
CASES += [one({"$toString": lit(v)}) for v in NESTED for v in ([v] if isinstance(v, dict) else [v, {"x": v}])] + [one({"$toString": lit([v])}) for v in NESTED if isinstance(v, list)] + [one({"$toString": lit([[v]])}) for v in TYPES]
CASES += [one({"$toString": lit(v)}) for v in ([R.choice([1, -1]) * R.random() * 10 ** R.randint(-30, 30) for _ in range(200)] + [float(R.randint(-10**18, 10**18)) for _ in range(30)] + [Dec(f"{R.randint(-10**R.randint(1, 34) + 1, 10**R.randint(1, 34) - 1)}E{R.randint(-50, 50)}") for _ in range(200)])]
CASES += [one({"$toDecimal": lit(R.choice([1, -1]) * R.random() * 10 ** R.randint(-30, 30))}) for _ in range(150)] + [one({"$toDouble": lit(Dec(f"{R.randint(-10**34 + 1, 10**34 - 1)}E{R.randint(-340, 300)}"))}) for _ in range(150)] + [one({"$toDouble": repr(R.random() * 10 ** R.randint(-300, 300))[:R.randint(4, 24)]}) for _ in range(150)]
CASES += [one({"$toString": lit([2.0 ** i for i in range(a, a + 90)])}) for a in range(-1070, 1000, 90)]
CASES += [one({"$toString": lit([float(R.randint(2**52, 2**53 - 1)) * 2.0 ** R.randint(-12, 25) for _ in range(100)])}) for _ in range(30)]
# new values, which are never the same
def made(op, a, check): return one({"$let": {"vars": {"x": {op: a}}, "in": check}})
for op, a in [("$createObjectId", {}), ("$createUUID", {}), ("$createUUID", []), ("$currentDate", {}), ("$currentDate", [])]:
    CASES += [made(op, a, {"$type": "$$x"}), one({"$ne": [{op: a}, {op: a}]}) if op != "$currentDate" else one({"$gte": [{op: a}, "$$NOW"]}), made(op, a, {"$lt": [{"$abs": {"$subtract": [{"$toDate": "$$x"}, "$$NOW"]}}, 60000]}) if op != "$createUUID" else made(op, a, {"$subtype": "$$x"}), made(op, a, {"$substrCP": [{"$toString": "$$x"}, 14, 1]}) if op == "$createUUID" else made(op, a, {"$toBool": "$$x"})]
for op in ("$createObjectId", "$createUUID", "$currentDate"): CASES += [one({op: a}) for a in (None, 5, "x", "$v", {"a": 1}, [1], [{}], {"$literal": {}}, {"$nope": 1}, True)]
