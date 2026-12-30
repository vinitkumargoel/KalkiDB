"""Collation: the order of every language MongoDB knows, each option, the default of a collection, and random strings."""
import itertools, random
from bson import Code, Regex
from cases._make import no as bad, EN2

A = "Collection types, validation and collation"
CASES = []
def case(feature, name, setup, steps, **k): CASES.append({"area": A, "feature": feature, "name": name, "setup": setup, "steps": steps, **k})
def docs(words): return [{"_id": i, "s": s} for i, s in enumerate(words)]
def find(f, c, **k): return {"run": {"find": "c", "filter": f, **({"collation": c} if c else {}), **k}, "all": True, "unordered": "sort" not in k}
def order(c, up=1): return find({}, c, sort={"s": up, "_id": 1})
def agg(c, *p): return {"run": {"aggregate": "c", "pipeline": list(p), "cursor": {}, **({"collation": c} if c else {})}, "all": True, "unordered": not any("$sort" in s for s in p)}

# ---------------------------------------------------------------- the order of each language
F = "Collation: language order"
COMMON = ["a", "A", "b", "B", "z", "Z", "aa", "ab", "Ab", "AB", "á", "Á", "à", "â", "ä", "Ä", "å", "Å", "æ", "Æ", "ae", "ad", "af", "c", "ç", "č", "ć", "ch", "cz", "d", "ď", "đ", "ð", "dz", "dž", "e", "é", "è", "ê", "ë", "ě", "ę", "f", "g", "ğ", "ģ", "gy", "h", "hz", "i", "í", "ı", "İ", "I", "î", "ï", "j", "k", "ķ", "l", "ł", "ľ", "ll", "lj", "lz", "m", "n", "ñ", "ň", "ń", "nj", "ny", "nz", "o", "ó", "ö", "ő", "ô", "ø", "õ", "œ", "oe", "of", "p", "q", "r", "ř", "rr", "s", "š", "ś", "ş", "ș", "ß", "ss", "st", "sz", "t", "ť", "ţ", "ț", "þ", "th", "u", "ú", "ü", "ű", "ů", "ue", "uf", "v", "w", "x", "y", "ý", "ÿ", "ž", "ź", "ż", "zs", "zz"]
SCRIPTS = {"greek": "α ά β γ δ ε έ ζ η ή θ ι ϊ κ λ μ ν ξ ο π ρ σ ς τ υ φ χ ψ ω ώ Α Ω".split(), "cyrillic": "а б в г ґ ѓ д ђ е ё є ж з ѕ и і ї й ј к ќ л љ м н њ о п р с т ћ у ў ф х ц ч џ ш щ ъ ы ь э ю я А Я Ё".split(), "arabic": "ا أ إ آ ب پ ت ث ج چ ح خ د ذ ر ز ژ س ش ص ض ط ظ ع غ ف ق ك ک گ ل م ن ه و ي ی ى ئ ء".split(), "hebrew": "א ב ג ד ה ו ז ח ט י כ ך ל מ ם נ ן ס ע פ ף צ ץ ק ר ש ת".split(), "indic": "अ आ इ ई उ क ख ग घ ङ च ज ट ड त द न प ब म य र ल व श ष स ह अं क्ष ज्ञ ক খ গ ত ৎ ং ક ખ ગ".split() + ["க", "ங", "ச", "ஜ", "ஞ", "ட", "క", "ఖ", "గ", "ಕ", "ಖ", "ക", "ഖ", "ਕ", "ਖ", "ଓ", "କ", "ක", "ඛ"],
           "east": "あ い う か が き さ ざ し た だ ち は ば ぱ ア イ ウ カ ガ ー ァ ｱ 一 丁 七 万 三 上 下 中 人 日 本 東 京 大 小 山 川 水 火 金 木 土 가 나 다 라 마 각 힣 ㄱ".split(), "other": "ա բ գ և ა ბ გ ก ข ค ง เก แก โก กา ກ ຂ ཀ ཁ က ခ ក ខ አ በ ገ".split()}
LOCALES = ["af", "sq", "am", "ar", "hy", "as", "az", "az@collation=search", "bn", "be", "bs", "bs_Cyrl", "bg", "ca", "zh", "zh_Hant", "hr", "cs", "da", "dz", "en", "en_US", "en_US_POSIX", "eo", "et", "ee", "fo", "fil", "fi", "fr", "fr_CA", "ka", "de", "de_AT", "de@collation=phonebook", "el", "gu", "ha", "haw", "he", "hi", "hu", "is", "ig", "id", "ga", "it", "ja", "kn", "kk", "km", "kok", "ko", "ky", "lkt", "lo", "lv", "ln", "lt", "dsb", "lb", "mk", "ms", "ml", "mt", "mr", "mn", "my", "ne", "nb", "nn", "om", "or", "ps", "fa", "fa_AF", "pl", "pt", "pa", "ro", "ru", "se", "sr", "sr_Latn", "si", "sk", "sl", "es", "es@collation=traditional", "sw", "sv", "ta", "te", "th", "bo", "to", "tr", "uk", "hsb", "ur", "ug", "vi", "wae", "cy", "yi", "yo", "zu", "zh@collation=zhuyin"]
OWN = {"da": {"caseFirst": "off"}, "mt": {"caseFirst": "off"}, "fr_CA": {"backwards": False}}   # what these languages switch on, and strength 1 refuses
ALL = COMMON + list(itertools.chain(*SCRIPTS.values()))
EVERY = {"c": docs(ALL), "d": []}
for loc in LOCALES:
    case(F, f"{loc}: letters of all scripts, and pairs that only differ there", EVERY, [order({"locale": loc}), *[find({"s": w}, {"locale": loc, "strength": 1, **OWN.get(loc, {})}) for w in ("a", "i", "o", "aa", "ß", "ch", "å", "ё", "が", "ي")], find({"s": {"$gt": "l", "$lt": "o"}}, {"locale": loc}), {"run": {"create": "x", "collation": {"locale": loc}}}])
case(F, "words, in the languages the documentation shows", {"c": docs(["cote", "coté", "côte", "côté", "Göbel", "Goethe", "Goldmann", "Göthe", "Götz", "llama", "luz", "loco", "chico", "cuna", "dado", "ångström", "zebra", "äpple", "örn", "Ærø", "Aalborg", "Øl", "resume", "résumé", "Resume", "co-op", "coop", "CO-OP", "naïve", "naive"])}, [order({"locale": l, **o}) for l, o in (("fr", {}), ("fr_CA", {}), ("fr", {"backwards": True}), ("de", {}), ("de@collation=phonebook", {}), ("es", {}), ("es@collation=traditional", {}), ("sv", {}), ("da", {}), ("nb", {}), ("en", {}), ("simple", {}))])
# not zh@collation=stroke: MongoDB takes it only until somebody uses zh_Hant, which is the same order, and refuses it from then on
for n, c in enumerate(({"locale": "xx"}, {"locale": ""}, {"locale": 5}, {"locale": "EN"}, {"locale": "en-US"}, {"locale": "en_XX"}, {"locale": "de@collation=bogus"}, {"locale": "de@phonebook"}, {"locale": "root"}, {"strength": 2}, {"locale": "english"}, {"locale": "Simple"}, {"locale": "zh_Hans"}, {"locale": "es_MX"}, {"locale": "pt_BR"}, {"locale": "nl"}, {"locale": "nb_NO"}, {"locale": "zh@collation=zhuyin"}, {"locale": "zh@collation=pinyin"}, {"locale": "sv@collation=reformed"}, {"locale": "da", "strength": 1}, {"locale": "fr_CA", "strength": 1})):
    case(F, f"which names are known {n}: {c}", {"c": docs(["a"])}, [{"run": {"find": "c", "collation": c}}], fails="maybe")

# ---------------------------------------------------------------- options
WORDS = ["", " ", "a", "A", "á", "Á", "a b", "ab", "a-b", "a_b", "a.b", "AB", "Ab", "aB", "abc", "a1", "a10", "a2", "a02", "A2", "1", "10", "2", "02", "1.5", "1.10", "-1", "$1", "€2", "e\u0301", "é", "\u00e9a", "ﬁ", "fi", "FI", "①", "Ⅳ", "IV", "ａ", "x\0y", "xy", "\u200bz", "z", "ß", "ss", "SS", "ẞ", "가", "가", "か", "カ", "が", "!", "?", "a!", "a?", "日本", "🙂", "🙃", "٣", "3", "½"]
W = {"c": docs(WORDS)}
def options(feature, combos):
    for o in combos:
        c = {"locale": "en", **o}; eq = [find({"s": w}, c) for w in ("a", "á", "ab", "é", "ss", "fi", "2", "a10", "か", "xy", "z", "iv", "")]
        case(feature, f"sorted and compared: {o}", W, [order(c), order(c, -1), *eq, find({"s": {"$gte": "a", "$lte": "ab"}}, c), find({"s": {"$in": ["AB", "é", "10"]}}, c), find({"s": {"$ne": "ab"}}, c), agg(c, {"$group": {"_id": None, "n": {"$addToSet": "$s"}}}, {"$project": {"n": {"$size": "$n"}}}), agg(c, {"$project": {"c": {"$cmp": ["$s", "ab"]}, "e": {"$eq": ["$s", "A"]}, "i": {"$in": ["$s", ["A", "É"]]}}})])
options("Collation: strength", [{"strength": n} for n in range(1, 6)])
options("Collation: caseLevel, caseFirst", [{"strength": s, "caseLevel": l, "caseFirst": f} for s in (1, 2, 3) for l in (True, False) for f in ("upper", "lower", "off") if l or s == 3 or f == "off"])
for s, f in itertools.product((1, 2), ("upper", "lower")): case("Collation: caseLevel, caseFirst", f"caseFirst {f} needs strength 3 or a caseLevel, not {s}", {"c": docs(["a"])}, [bad({"find": "c", "collation": {"locale": "en", "strength": s, "caseFirst": f}}), bad({"create": "x", "collation": {"locale": "en", "strength": s, "caseFirst": f}})])
options("Collation: numericOrdering", [{"numericOrdering": True, "strength": s} for s in (1, 3)] + [{"numericOrdering": False}])
options("Collation: alternate, maxVariable, backwards", [{"alternate": "shifted", "maxVariable": m, "strength": s} for m in ("punct", "space") for s in (1, 2, 3, 4)] + [{"alternate": "non-ignorable"}, {"maxVariable": "space"}, {"backwards": True}, {"backwards": True, "strength": 2}, {"normalization": True}, {"alternate": "shifted", "strength": 5}])
case("Collation: numericOrdering", "numbers inside text, zeros in front, long ones, signs", {"c": docs(["v1", "v2", "v10", "v010", "v9", "v 9", "1", "2", "10", "1.5", "1.10", "1.9", "-5", "-10", "00", "0", "000", "9" * 30, "1" + "0" * 30, "9" * 260, "8" * 300, "a9b2", "a9b10", "a10b1", "٣", "4", "x", "1e3", "999", "+7", "1,000"])}, [order({"locale": "en", "numericOrdering": True}), find({"s": {"$gt": "9"}}, {"locale": "en", "numericOrdering": True}), find({"s": "10"}, {"locale": "en", "numericOrdering": True}), find({"s": "00"}, {"locale": "en", "numericOrdering": True}), order({"locale": "en"})])
for n, (o, feature) in enumerate([({"strength": 0}, "Collation: strength"), ({"strength": 6}, "Collation: strength"), ({"strength": "x"}, "Collation: strength"), ({"strength": 2.5}, "Collation: strength"), ({"strength": 2.0}, "Collation: strength"), ({"caseLevel": 5}, "Collation: caseLevel, caseFirst"), ({"caseLevel": "x"}, "Collation: caseLevel, caseFirst"), ({"caseFirst": "x"}, "Collation: caseLevel, caseFirst"), ({"caseFirst": 5}, "Collation: caseLevel, caseFirst"), ({"numericOrdering": "x"}, "Collation: numericOrdering"), ({"numericOrdering": 1}, "Collation: numericOrdering"), ({"alternate": "x"}, "Collation: alternate, maxVariable, backwards"), ({"maxVariable": "x"}, "Collation: alternate, maxVariable, backwards"), ({"backwards": "x"}, "Collation: alternate, maxVariable, backwards"), ({"backwards": True, "strength": 1}, "Collation: alternate, maxVariable, backwards"), ({"normalization": "x"}, "Collation: alternate, maxVariable, backwards"), ({"bogus": 1}, "Collation: strength"), ({"version": "1"}, "Collation: strength"), ({"version": "57.1"}, "Collation: strength")]):
    case(feature, f"taken or refused {n}: {o}", {"c": docs(["a"])}, [{"run": {"find": "c", "collation": {"locale": "en", **o}}}, {"run": {"create": "x", "collation": {"locale": "en", **o}}}], fails="maybe")

# ---------------------------------------------------------------- where a collation reaches
F = "Default collation of a collection"
PEOPLE = {"c": {"options": {"collation": EN2}, "docs": [{"_id": i, "s": s, "n": {"s": s}, "t": [s, "q"]} for i, s in enumerate(["bob", "BOB", "Al", "al", "Çem", "cem", "dan"])]}, "p": [{"_id": i, "s": s} for i, s in enumerate(["bob", "AL", "çem"])]}
S1 = {"$sort": {"_id": 1}}
case(F, "every command uses it", PEOPLE, [find({"s": "BOB"}, None), find({}, None, sort={"s": 1, "_id": 1}), {"count": "c", "query": {"s": "al"}}, {"distinct": "c", "key": "s"}, {"update": "c", "updates": [{"q": {"s": "Bob"}, "u": {"$set": {"u": 1}}, "multi": True}]}, {"findAndModify": "c", "query": {"s": "AL"}, "sort": {"_id": -1}, "update": {"$set": {"f": 1}}}, {"delete": "c", "deletes": [{"q": {"s": "DAN"}, "limit": 0}]}, find({"t": "BOB"}, None), find({"n": {"s": "BOB"}}, None), find({"s": Regex("^b")}, None)], sets=["values"])
case(F, "every command can choose another", PEOPLE, [find({"s": "BOB"}, {"locale": "simple"}), find({}, {"locale": "simple"}, sort={"s": 1}), {"count": "c", "query": {"s": "al"}, "collation": {"locale": "simple"}}, {"distinct": "c", "key": "s", "collation": {"locale": "simple"}}, {"update": "c", "updates": [{"q": {"s": "bob"}, "u": {"$set": {"u": 1}}, "multi": True, "collation": {"locale": "simple"}}]}, {"delete": "c", "deletes": [{"q": {"s": "DAN"}, "limit": 0, "collation": {"locale": "simple"}}]}, find({"s": "cem"}, {"locale": "en", "strength": 1})], sets=["values"])
case(F, "in pipelines: match, group, lookup, sets, sorted arrays", PEOPLE, [agg(None, {"$match": {"s": "AL"}}, S1), agg(None, {"$group": {"_id": "$s", "n": {"$sum": 1}}}, {"$group": {"_id": None, "k": {"$sum": 1}, "n": {"$sum": "$n"}}}), agg(None, {"$lookup": {"from": "p", "localField": "s", "foreignField": "s", "as": "j"}}, S1), agg({"locale": "simple"}, {"$lookup": {"from": "p", "localField": "s", "foreignField": "s", "as": "j"}}, S1), {"run": {"aggregate": "p", "pipeline": [{"$lookup": {"from": "c", "localField": "s", "foreignField": "s", "as": "j"}}, S1], "cursor": {}}}, agg(None, {"$project": {"a": {"$setUnion": [["a", "A"], ["$s"]]}, "b": {"$cmp": ["$s", "bob"]}, "c": {"$max": ["$s", "B"]}, "d": {"$indexOfArray": [["BOB", "x"], "$s"]}, "e": {"$strcasecmp": ["$s", "bob"]}, "f": {"$sortArray": {"input": ["b", "A", "a", "B"], "sortBy": 1}}, "g": {"$switch": {"branches": [{"case": {"$eq": ["$s", "AL"]}, "then": 1}], "default": 0}}}}, S1), agg(None, {"$sort": {"s": 1, "_id": -1}}, {"$setWindowFields": {"partitionBy": "$s", "sortBy": {"_id": 1}, "output": {"r": {"$documentNumber": {}}}}}, S1)])
case(F, "$pull, $addToSet, arrayFilters, $min and $max compare with it", PEOPLE, [{"update": "c", "updates": [{"q": {"_id": 0}, "u": u, **k}]} for u, k in (({"$addToSet": {"t": "Q"}}, {}), ({"$pull": {"t": "BOB"}}, {}), ({"$pull": {"t": {"$in": ["Q"]}}}, {}), ({"$push": {"t": {"$each": ["b", "A", "C", "a"], "$sort": 1}}}, {}), ({"$set": {"t.$[e]": "hit"}}, {"arrayFilters": [{"e": "A"}]}), ({"$min": {"s": "AZ"}}, {}), ({"$max": {"s": "aZ"}}, {}))])
case(F, "a unique _id follows it", {"c": {"options": {"collation": EN2}}}, [{"insert": "c", "documents": [{"_id": "a"}, {"_id": "b"}, {"_id": {"k": "x"}}]}, bad({"insert": "c", "documents": [{"_id": "A"}]}), bad({"insert": "c", "documents": [{"_id": {"k": "X"}}]}), find({"_id": "B"}, None), find({"_id": "B"}, {"locale": "simple"}), {"delete": "c", "deletes": [{"q": {"_id": "A"}, "limit": 1}]}, find({}, None, sort={"_id": -1})])
case(F, "how it is listed in full, and what can't be changed", {}, [{"create": "a", "collation": {"locale": "fr_CA"}}, {"create": "b", "collation": {"locale": "da", "strength": 1, "numericOrdering": True}}, {"create": "c", "collation": {"locale": "simple"}}, {"createIndexes": "a", "indexes": [{"key": {"x": 1}, "name": "x"}]}, bad({"collMod": "a", "collation": {"locale": "en"}}), bad({"create": "a"}), {"create": "a", "collation": {"locale": "fr_CA"}}, {"aggregate": "a", "pipeline": [{"$out": "e"}], "cursor": {}}])
F = "Collation: simple"
case(F, "bytes decide without a collation", W, [order(None), order({"locale": "simple"}), order(None, -1), find({"s": {"$gt": "a", "$lt": "b"}}, None), find({"s": "a"}, {"locale": "simple"}), agg(None, {"$group": {"_id": "$s"}}, {"$sort": {"_id": 1}})])

# ---------------------------------------------------------------- the keys of a sort
# They are no valid text and arrive with replacements, so their lengths and hashes are compared as well. Pipelines come before the index: in
# one whose sort goes along an index with a collation, MongoDB applies the collation to the keys once more.
KEY = {"$meta": "sortKey"}
BYTES = {"$project": {"n": {"$bsonSize": {"k": KEY}}, "h": {"$toHashedIndexKey": KEY}}}
MIXED = [*WORDS, None, 1, True, Code("B"), Regex("A", "i"), b"A", {"x": "á", "y": {"z": "B"}}, {"x": ["a", "B"]}, ["B", "á"], [["B"]], [{"x": "A"}], []]
KEYED = [{"_id": i, "s": s, "e": [{"p": "A", "q": "b"}, {"p": "á", "q": "C"}], "w": "Z"} for i, s in enumerate(MIXED)]
for o in (None, {"strength": 1}, {"strength": 2}, {}, {"strength": 1, "caseLevel": True}, {"strength": 5, "alternate": "shifted"}, {"numericOrdering": True}):
    c = o if o is None else {"locale": "en", **o}
    for by in ({"s": 1, "_id": 1}, {"s": -1, "_id": 1}, {"w": 1, "s": -1, "_id": 1}, {"e.p": 1, "e.q": -1, "_id": 1}, {"s.x": 1, "_id": 1}, {"s.0": 1, "_id": 1}):
        case("Collation: strength", f"the sort key: {o} by {by}", {"c": KEYED}, [find({}, c, sort=by, projection={"k": KEY}), agg(c, {"$sort": by}, {"$project": {"k": KEY}}), agg(c, {"$sort": by}, BYTES),
             agg(c, {"$setWindowFields": {"sortBy": by, "output": {"n": {"$sum": 1, "window": {"documents": ["unbounded", "current"]}}}}}, BYTES),
             {"createIndexes": "c", "indexes": [{"key": by, "name": "i", **({"collation": c} if c else {})}]}, find({}, c, sort=by, projection={"k": KEY}, hint="i")])
case("Default collation of a collection", "the sort key follows it", PEOPLE, [find({}, None, sort={"s": 1, "_id": 1}, projection={"k": KEY}), agg(None, {"$sort": {"s": 1, "_id": 1}}, BYTES), find({}, {"locale": "simple"}, sort={"s": 1, "_id": 1}, projection={"k": KEY})])

# ---------------------------------------------------------------- random strings, languages and options
PARTS = ["a", "A", "b", "z", "ä", "å", "é", "e\u0301", "ø", "ß", "ch", "ll", "dž", "i", "ı", "İ", " ", "-", ".", "_", "'", "1", "10", "02", "9", "$", "\u0301", "\u0308", "ﬁ", "ё", "й", "и\u0306", "α", "ά", "ש", "ا", "か", "が", "ー", "日", "가", "각", "ก", "เ", "क", "🙂", "\u200d", "\0", "ａ", "Ⅳ"]
def generate(seed):
    n = 0
    while True:
        R = random.Random(f"{seed}/{n}"); pool = R.sample(PARTS, R.choice([3, 8, 20])); words = list(dict.fromkeys("".join(R.choice(pool) for _ in range(R.randrange(6))) for _ in range(60)))
        c = {"locale": R.choice(LOCALES if R.random() < .5 else ["en", "de", "fr", "sv", "ja"])}
        if R.random() < .7: c["strength"] = R.randrange(1, 6)
        for k, vs in (("caseLevel", [True, False]), ("caseFirst", ["upper", "lower"]), ("numericOrdering", [True]), ("alternate", ["shifted"]), ("maxVariable", ["punct", "space"]), ("backwards", [True]), ("normalization", [True])):
            if R.random() < .25: c[k] = R.choice(vs)
        if c.get("strength", 3) < 3 and not c.get("caseLevel"): c.pop("caseFirst", None)
        if c.get("strength", 3) == 1: c.pop("backwards", None)
        if c.get("strength", 3) < 3: c.update({k: v for k, v in OWN.get(c["locale"], {}).items() if k not in c})
        idx = {"key": {"s": 1}, "name": "s", "collation": c}; q = lambda: {R.choice(["$eq", "$gt", "$gte", "$lt", "$lte", "$ne"]): R.choice(words)}
        steps = [order(c), order(c, -1), {"createIndexes": "c", "indexes": [idx]}]
        for _ in range(6): f = {"s": q()}; steps += [{**find(f, c, hint={"$natural": 1}), "same": str(f)}, {**find(f, c, hint="s"), "same": str(f)}]
        yield {"area": A, "feature": "Collation: language order", "name": f"random {seed}/{n}", "setup": {"c": docs(words)}, "steps": steps, "random": True}; n += 1
