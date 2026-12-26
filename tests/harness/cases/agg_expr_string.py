"""Text operators and regular expressions."""
from oplib import *

CASES = []
add = adder(CASES)

TEXTS = ["Hello World", "", " ", "crème brûlée", "日本語テキスト", "😀 smile 😀", "a\0b\0", "ÀÉÎ ß ı İ ǅ ﬁ", "e\u0301te\u0301", "\t\n pad \r\n\u00a0\u2003", "aaaaaa", "a.b.c", "$price", "ABC abc", "x" * 300, "tab\there", "line1\nline2\r\nline3"]
S = [{"_id": i, "s": s, "n": None, "e": "", "x": "l", "a": ["b", "c"], "i": i} for i, s in enumerate(TEXTS)]
FEW = [d for d in S if d["_id"] in (0, 1, 3, 4, 10)]
ALL = ["$concat", "$split", "$strLenBytes", "$strLenCP", "$strcasecmp", "$substr", "$substrBytes", "$substrCP", "$toLower", "$toUpper", "$indexOfBytes", "$indexOfCP", "$trim", "$ltrim", "$rtrim", "$replaceOne", "$replaceAll", "$regexFind", "$regexFindAll", "$regexMatch"]
for op in ALL: add(arity(op))
for op in ("$strLenBytes", "$strLenCP", "$toLower", "$toUpper"): add(sweep(op), sweep(op, lambda x: {op: [x]}, "every type in a list"), exprs(op, "texts", S, [{op: "$s"}, {op: ["$s"]}, {op: {"$concat": ["$s", "É"]}}]), contexts(op, {op: "$s"}, FEW))
for op in ("$concat", "$split", "$strcasecmp"):
    add(pairs(op), sweep(op, lambda x: {op: ["abc", x]}, "after a text"), sweep(op, lambda x: {op: [x, "b"]}, "before a text"), contexts(op, {op: ["$s", "l"]}, FEW))
add(exprs("$concat", "none, one and many", S, [{"$concat": x} for x in ([], ["$s"], "$s", ["$s", "-", "$s"], ["$s", "$n"], ["$n"], ["$none", "$s"], ["a", "b", "$s", "c", "d"], [{"$concat": ["$s", "1"]}, "2"], ["$s"] * 20)]),
    exprs("$split", "separators", S, [{"$split": ["$s", x]} for x in ("l", " ", "aa", "a", "xyz", ".", "\0", "è", "é", "日", "😀", "\n", "Hello World", "$e" and "b")] + [{"$split": ["$n", "a"]}, {"$split": ["$none", "a"]}, {"$split": ["a", "$n"]}, {"$split": ["a-b-", "-"]}, {"$split": ["-", "-"]}, {"$split": ["--a", "-"]}]),
    refused("$split", "an empty separator", S, [{"$split": ["$s", ""]}, {"$split": ["$s", "$e"]}]),
    [case(EXPR, "$split", "by a regular expression", {"c": S}, [maybe(project({"$split": ["$s", x]})) for x in (Re("[ o]"), Re("l+"), Re("(l)(l)?"), Re("L", "i"), Re("\\s+"), Re(""), Re("^H"), Re("x*"), Re("(a)|(b)"), Re("\\R"), Re("[^a-z]+", "i"), Re("(?<=l)"), Re("."), Re("nothing"))], state=False)],
    exprs("$strcasecmp", "texts with each other", S, [{"$strcasecmp": ["$s", t]} for t in TEXTS + ["hello world", "CRÈME BRÛLÉE", "abc ABC", "a.B"]]))
for op in ("$substr", "$substrBytes", "$substrCP"):
    f = lambda a, b, c: {op: [a, b, c]}
    add(sweep(op, lambda x: f(x, 1, 2), "every type as text"), sweep(op, lambda x: f("abcdef", x, 2), "every type as start"), sweep(op, lambda x: f("abcdef", 1, x), "every type as length"), contexts(op, f("$s", 1, 3), FEW),
        case(EXPR, op, "starts and lengths", {"c": S}, [maybe(project(f(t, i, n))) for t in ("abcdef", "日本語", "é😀x", "") for i in (0, 1, 2, 3, 4, 6, 7, 100, -1, L(1), 1.0, 1.5) for n in (0, 1, 2, 3, 5, 100, -1, L(2), 2.7)], state=False),
        case(EXPR, op, "stored texts, from each character", {"c": S}, [maybe(project(f("$s", i, n), {"_id": k})) for k in range(len(S)) for i, n in ((0, 1), (1, 1), (2, 3), (3, 4), (0, -1), (5, 200))], state=False))
    if op != "$substrCP": add(case(EXPR, op, "a negative length takes the rest", {"c": FEW}, [maybe(project(f("$s", i, -1))) for i in (0, 1, 3, 50)], state=False))
for op in ("$indexOfBytes", "$indexOfCP"):
    add(pairs(op), sweep(op, lambda x: {op: ["abcabc", "b", x]}, "every type as start"), sweep(op, lambda x: {op: ["abcabc", "b", 0, x]}, "every type as end"), contexts(op, {op: ["$s", "l"]}, FEW),
        exprs(op, "texts to look for", S, [{op: ["$s", x]} for x in ("l", "", "o W", "é", "日", "本語", "😀", "\0", "zzz", "$s", " ")] + [{op: ["$n", "a"]}, {op: ["$none", 5]}]),
        case(EXPR, op, "ranges", {"c": FEW}, [maybe(project({op: [t, "a", i, j]})) for t in ("ababa", "éaéa", "") for i in (0, 1, 2, 5, 9, -1) for j in (0, 1, 3, 5, 9, -1)] + [maybe(project({op: ["$s", "l", i]})) for i in (0, 3, 4, 50)] + [maybe(project({op: ["$s", "", i]})) for i in (0, 3, 11, 12, 50)], state=False))
for op in ("$trim", "$ltrim", "$rtrim"):
    add(sweep(op, lambda x: {op: {"input": x}}), sweep(op, lambda x: {op: {"input": "abcba", "chars": x}}, "every type as characters"), broken_expr(op, FEW, {"input": "$s", "chars": "Hd"}), contexts(op, {op: {"input": "$s"}}, FEW),
        exprs(op, "texts", S, [{op: {"input": "$s"}}] + [{op: {"input": "$s", "chars": c}} for c in (" ", "a", "Hd", "ab", "日ト", "😀", "\0ab", "è", "$s", "x", "\t\n ", "$n", "$none")] + [{op: {"input": "$n"}}, {op: {"chars": "a", "input": "abca"}}]),
        exprs(op, "every kind of white space", [{"_id": i, "s": chr(c) + "a" + chr(c)} for i, c in enumerate([0, *range(9, 14), 32, 0x85, 0xa0, 0x1680, *range(0x2000, 0x200c), 0x2028, 0x2029, 0x202f, 0x205f, 0x3000, 0xfeff])], [{op: {"input": "$s"}}]),
        case(EXPR, op, "no characters to remove", {"c": FEW}, [maybe(project({op: {"input": "$s", "chars": ""}}))], state=False))
for op in ("$replaceOne", "$replaceAll"):
    f = lambda i, a, b: {op: {"input": i, "find": a, "replacement": b}}
    add(sweep(op, lambda x: f(x, "a", "b"), "every type as input"), sweep(op, lambda x: f("abc", x, "b"), "every type to find"), sweep(op, lambda x: f("abc", "a", x), "every type as replacement"), broken_expr(op, FEW, {"input": "$s", "find": "l", "replacement": "L"}), contexts(op, f("$s", "l", "-"), FEW),
        triples(op, f, ["string", "string empty", "null", "missing", "int", "array"]),
        exprs(op, "texts", S, [f("$s", a, b) for a, b in (("l", "L"), ("", "-"), ("aa", "a"), ("a", "aa"), ("日", ""), ("é", "e"), ("😀", "🎉"), ("\0", "0"), (".", "$1"), ("$s", "all"), ("l", "$s"), ("$n", "x"), ("x", "$none"), ("Hello", "\\0"), ("\n", " "))]),
        case(EXPR, op, "by a regular expression", {"c": S}, [maybe(project(f("$s", r, t))) for r, t in ((Re("[aeiou]"), "*"), (Re("(l+)"), "[$1]"), (Re("l", "i"), "L"), (Re("^"), ">"), (Re("$"), "<"), (Re("x*"), "-"), (Re("\\bW"), "w"), (Re("(?<w>o)"), "${w}"), (Re("L"), "\\1"), (Re("."), ""), (Re(".", "s"), "."), (Re("line", "m"), "row"), (Re("日|語"), "x"), (Re("é"), "$0"))], state=False))
STR = [{"_id": i, "s": s} for i, s in enumerate(["Hello World", "hello\nworld", "", "crème brûlée", "日本語 日本", "aaa", "a1b22c333", "2024-02-29T13:45", "foo.bar@example.com", "x\r\ny", "ÀÉ", None, "😀a😀"])] + [{"_id": 99}]
RX = [("l", ""), ("L", "i"), ("^h", ""), ("^H", "i"), ("^w", "m"), ("o$", ""), ("o$", "m"), ("o.w", ""), ("o.w", "s"), ("o . w  # comment", "x"), ("(a)(\\d)?", ""), ("(\\d+)", ""), ("(?<year>\\d{4})-(\\d\\d)", ""), ("[^\\w\\s]", ""), ("\\bw", "i"), ("a*", ""), ("", ""), ("a+?", ""), ("(a|b)+", ""), ("(?i)HELLO", ""),
      ("(?=o)", ""), ("(?<=l)o", ""), ("(?!l)o", ""), ("(.)\\1", ""), ("日", ""), ("è", ""), ("[à-ÿ]", "i"), ("é", "i"), ("\\p{L}+", ""), ("\\p{Lu}", ""), ("\\d{2,3}", ""), ("(a)|(b)|(c)", ""), ("x\\R", ""), ("\\x41", "i"), ("[[:alpha:]]+", ""), ("a{2}", ""), ("(?>a+)", ""), ("a++", ""), ("\\Ahello", ""), ("world\\z", ""), ("\\u", ""), ("((a)(a))", ""), ("(z)?", ""), ("\\S+@\\S+", ""), (".", "is"), ("😀", "")]
for op in ("$regexFind", "$regexFindAll", "$regexMatch"):
    f = lambda i, r, **k: {op: {"input": i, "regex": r, **k}}
    add(sweep(op, lambda x: f(x, "a"), "every type as input"), sweep(op, lambda x: f("abc", x), "every type as pattern"), sweep(op, lambda x: f("abc", "B", options=x), "every type as options"), broken_expr(op, STR, {"input": "$s", "regex": "o", "options": "i"}), contexts(op, f("$s", "o"), STR),
        *[case(EXPR, op, f"/{r}/{o}".replace("\n", " "), {"c": STR}, [maybe(project(f("$s", r, options=o))), maybe(project(f("$s", Re(r, o)))), maybe(project(f("$s", Re(r, "") if o else r, **({"options": o} if o else {}))))], state=False) for r, o in RX],
        case(EXPR, op, "patterns and options that are refused", {"c": STR}, [bad(project(f("$s", r, **k))) for r, k in (("(", {}), ("[a", {}), ("a**", {}), ("(?<n", {}), ("a", {"options": "z"}), ("a", {"options": "ii?"}), (Re("a", "i"), {"options": "m"}), ("a\0b", {}), ("a", {"options": "i\0"}), ("\\", {}))], state=False),
        exprs(op, "a pattern from a field", [{"_id": 1, "s": "abcABC", "r": "b", "o": "i"}, {"_id": 2, "s": "abc", "r": Re("C", "i"), "o": None}, {"_id": 3, "s": "abc"}, {"_id": 4, "s": None, "r": "a"}], [f("$s", "$r"), f("$s", {"$ifNull": ["$r", "z"]}), f("$none", "$r"), f("$s", "$n"), f("$s", "a", options="$n")]),
        exprs(op, "a long text", [{"_id": 1, "s": "ab" * 5000}], [{"$size": f("$s", "b")} if op == "$regexFindAll" else f("$s", "b$"), f("$s", "c")]))
