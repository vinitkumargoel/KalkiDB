"""Sends damaged wire messages to a server and checks that it neither dies, hangs nor fails inside.
usage: fuzz.py <server binary> <port> <seconds> <seed>   (use a debug build: it checks for overflows)"""
import os, random, shutil, socket, struct, subprocess, sys, tempfile, time
import bson, pymongo
from bson import Int64, ObjectId
from bson.codec_options import CodecOptions, DatetimeConversion

binary, port, secs, seed = sys.argv[1], int(sys.argv[2]), float(sys.argv[3]), int(sys.argv[4])
R = random.Random(seed)
root = tempfile.mkdtemp(prefix="fuzz")
log = open(root + "/log", "w")
server = subprocess.Popen([binary, "--port", str(port), "--dbpath", root + "/d"], stdout=log, stderr=log)

def message(body, seq=None):
    s = b"\0" + bson.encode({**body, "$db": "f"})
    if seq:
        x = seq[0].encode() + b"\0" + b"".join(bson.encode(q) for q in seq[1])
        s += b"\1" + struct.pack("<i", len(x) + 4) + x
    return struct.pack("<iiiiI", 20 + len(s), 1, 0, 2013, 0) + s

NUM = [0, 1, -1, 2**31 - 1, -2**31, Int64(2**63 - 1), Int64(-2**63), 1.5, float("nan"), float("inf"), -float("inf"), 1e300, bson.Decimal128("1E+6000"), bson.Decimal128("NaN")]
def value(depth=2):
    k = R.randrange(12)
    if k < 4: return R.choice(NUM)
    if k < 6: return R.choice(["", "a", "é" * 9, "x.y", "$a", "$$ROOT", "$$NOPE", "2026-02-30T00:00:00Z"])
    if k < 8 and depth: return [value(depth - 1) for _ in range(R.randrange(4))]
    if k < 10 and depth: return {R.choice(["a", "b", "", "$x", "a.b", "0"]): value(depth - 1) for _ in range(R.randrange(3))}
    return R.choice([None, True, ObjectId(), bson.datetime.datetime(2026, 1, 1), bson.Regex("(a+)+$", "i"), bson.MinKey(), bson.Binary(b"abc"), bson.Timestamp(1, 2), bson.Code("f"), bson.DatetimeMS(2**63 - 1), bson.DatetimeMS(-2**63)])

F = ["$abs", "$add", "$and", "$arrayElemAt", "$arrayToObject", "$avg", "$ceil", "$cmp", "$concat", "$concatArrays", "$cond", "$convert", "$dateAdd", "$dateDiff", "$dateFromParts", "$dateFromString", "$dateSubtract", "$dateToParts", "$dateToString", "$dateTrunc", "$dayOfYear", "$divide", "$eq", "$exp", "$filter", "$first", "$firstN", "$floor", "$getField", "$ifNull", "$in", "$indexOfArray", "$indexOfCP", "$isoWeek", "$let", "$ln", "$log", "$ltrim", "$map", "$max", "$mergeObjects", "$min", "$mod", "$multiply", "$not", "$objectToArray", "$pow", "$range", "$reduce", "$regexFindAll", "$regexMatch", "$replaceAll", "$reverseArray", "$round", "$setDifference", "$setField", "$setUnion", "$size", "$slice", "$sortArray", "$split", "$sqrt", "$strLenBytes", "$strcasecmp", "$substrBytes", "$substrCP", "$subtract", "$sum", "$switch", "$toDate", "$toDecimal", "$toInt", "$toLong", "$toObjectId", "$toString", "$trim", "$trunc", "$type", "$week", "$year", "$zip", "$bitAnd", "$toHashedIndexKey"]
NAMED = {"$dateAdd": ["startDate", "unit", "amount", "timezone"], "$dateSubtract": ["startDate", "unit", "amount"], "$dateDiff": ["startDate", "endDate", "unit", "startOfWeek"], "$dateTrunc": ["date", "unit", "binSize", "startOfWeek"], "$dateFromParts": ["year", "month", "day", "hour", "minute", "second", "millisecond", "isoWeekYear"], "$dateToString": ["date", "format", "timezone"], "$dateFromString": ["dateString", "format"], "$dateToParts": ["date", "iso8601"], "$filter": ["input", "cond", "limit"], "$map": ["input", "in"], "$convert": ["input", "to", "onError"], "$firstN": ["input", "n"], "$sortArray": ["input", "sortBy"], "$regexFindAll": ["input", "regex"], "$regexMatch": ["input", "regex"], "$replaceAll": ["input", "find", "replacement"], "$trim": ["input", "chars"], "$zip": ["inputs", "useLongestLength"], "$round": None}
def expr(depth=2):
    if not depth or R.random() < .3: return R.choice(["$a", "$b", "$l", "$n.k", "$t", value(1)])
    f = R.choice(F)
    if NAMED.get(f) and R.random() < .9:
        special = {"unit": ["day", "week", "month", "quarter", "year", "millisecond", "hour"], "format": ["%Y-%m-%dT%H:%M:%S.%LZ", "%G %V %u %%", "%"], "timezone": ["+05:30", "UTC", "Asia/Kolkata", "x"], "to": ["int", "long", "date", "string", "decimal", "objectId", 3], "startOfWeek": ["mon"]}
        return {f: {k: R.choice(special[k]) if k in special and R.random() < .9 else R.choice(["$t", "$$NOW"]) if "ate" in k and R.random() < .8 else expr(depth - 1) for k in NAMED[f]}}
    return {f: expr(depth - 1) if R.random() < .3 else [expr(depth - 1) for _ in range(R.randrange(4))]}
def query():
    ops = ["$eq", "$gt", "$lte", "$ne", "$in", "$nin", "$exists", "$type", "$mod", "$size", "$all", "$elemMatch", "$not", "$regex", "$bitsAllSet"]
    return R.choice([lambda: {}, lambda: {"_id": R.randrange(60)}, lambda: {R.choice(["a", "l", "n.k", "l.c", "t"]): value()}, lambda: {R.choice(["a", "l", "n.k", "l.c", "l.0"]): {R.choice(ops): value()}}, lambda: {R.choice(["$and", "$or", "$nor"]): [query(), query()]}, lambda: {"$expr": expr()}])()
def update():
    ops = ["$set", "$inc", "$mul", "$unset", "$push", "$pull", "$addToSet", "$pop", "$rename", "$min", "$max", "$currentDate", "$setOnInsert", "$bit", "$pullAll"]
    fields = ["a", "l", "l.0", "l.$[]", "l.$", "n.k", "l.2.c", "z.y.x", "l.40", "n", "b"]
    if R.random() < .2: return [{"$set": {R.choice(["a", "n.q", "l"]): expr()}}]
    return {R.choice(ops): {R.choice(fields): R.choice([value(), {"$each": [value()], "$slice": R.choice(NUM), "$position": R.choice(NUM)}])} for _ in range(R.choice([1, 1, 2]))}
def stage():
    return R.choice([lambda: {"$match": query()}, lambda: {"$project": {"x": expr()}}, lambda: {"$group": {"_id": expr(1), "x": {R.choice(["$sum", "$avg", "$push", "$min", "$first", "$addToSet", "$stdDevPop"]): expr()}}}, lambda: {"$sort": {R.choice(["a", "l", "n.k"]): R.choice([1, -1, 0])}},
        lambda: {"$limit": R.choice(NUM)}, lambda: {"$skip": R.choice(NUM)}, lambda: {"$unwind": R.choice(["$l", "$n", "l"])}, lambda: {"$replaceRoot": {"newRoot": expr()}}, lambda: {"$bucket": {"groupBy": "$a", "boundaries": [value(), value(), value()], "default": value()}}, lambda: {"$lookup": {"from": "c", "localField": "a", "foreignField": "_id", "as": "j"}},
        lambda: {"$setWindowFields": {"partitionBy": expr(1), "sortBy": {"a": 1}, "output": {"w": {R.choice(["$sum", "$avg", "$rank", "$shift"]): expr(1), "window": {"documents": [R.choice(NUM), R.choice(NUM)]}}}}}, lambda: {"$facet": {"x": [stage()]}}, lambda: {"$sample": {"size": R.choice(NUM)}}, lambda: {R.choice(["$count", "$sortByCount", "$unionWith", "$densify", "$fill"]): value()}])()
def make():
    i = R.randrange(60)
    doc = {"_id": R.choice([i, float(i), str(i)]), "a": R.choice([R.randrange(9), value()]), "s": "x" * R.randrange(40), "l": [1, "b", {"c": 2}], "n": {"k": 1.5}, "t": bson.datetime.datetime(2026, 1, 1 + i % 28)}
    size = {"batchSize": R.choice([0, 1, 5, 101, -1, 2**31 - 1])}
    return R.choice([
        lambda: message({"insert": "c"}, ("documents", [doc, {**doc, "_id": i + 60}])), lambda: message({"insert": "c", "documents": [doc]}),
        lambda: message({"find": "c", "filter": query(), **size, "sort": {R.choice(["a", "l", "_id"]): 1}, "limit": R.choice([0, 1, 7, -3]), "skip": R.choice([0, 3, 2**31 - 1])}),
        lambda: message({"find": "c", "filter": query(), "projection": {R.choice(["a", "l.c", "l"]): R.choice([1, 0, {"$slice": R.choice(NUM)}, {"$slice": [R.choice(NUM), R.choice(NUM)]}, {"$elemMatch": query()}, expr()])}}),
        lambda: message({"getMore": Int64(R.randrange(-3, 9)), "collection": "c", **size}),
        lambda: message({"update": "c"}, ("updates", [{"q": query(), "u": update(), "upsert": R.random() < .1, "multi": R.random() < .3}])),
        lambda: message({"findAndModify": "c", "query": query(), "update": update(), "new": True}), lambda: message({"delete": "c", "deletes": [{"q": query(), "limit": 1}]}),
        lambda: message({"aggregate": "c", "pipeline": [stage() for _ in range(R.randrange(1, 4))], "cursor": size}), lambda: message({"aggregate": "c", "pipeline": [{"$project": {"x": expr(3)}}], "cursor": {}}), lambda: message({"distinct": "c", "key": R.choice(["a", "l", "l.c", ""]), "query": query()}),
        lambda: message({"createIndexes": "c", "indexes": [{"key": {R.choice(["a", "l", "l.c", "n", "$x", ""]): R.choice([1, -1, 0, "text", 1.5])}, "name": R.choice("abc"), "sparse": R.choice([True, False]), "partialFilterExpression": query()}]}),
        lambda: message({"dropIndexes": "c", "index": "*"}), lambda: message({"collStats": "c", "scale": R.choice(NUM)}), lambda: message({R.choice(["explain"]): {"find": "c", "filter": query()}}),
        lambda: message({R.choice(["hello", "ping", "serverStatus", "listCollections", "listIndexes", "dbStats", "saslStart", "saslContinue", "killCursors", "createUser", "usersInfo", "validate", "currentOp", "top", "nope", "endSessions", "create", "collMod", "hostInfo", "listDatabases", "profile"]): R.choice([1, "c", value()]), "payload": bson.Binary(b"n,,n=a,r=b"), "mechanism": "SCRAM-SHA-256", "conversationId": 1, "pwd": "x", "roles": [value()], "cursors": [value()]})])()
def mutate(m):
    m = bytearray(m)
    for _ in range(R.choice([0, 0, 0, 1, 1, 2, 4])):
        k, p = R.randrange(5), R.randrange(16, len(m))
        if k == 0: m[p] = R.randrange(256)
        elif k == 1: m[p] ^= 1 << R.randrange(8)
        elif k == 2: m[p:p + 4] = struct.pack("<I", R.choice([0, 1, 4, 5, 0x7FFFFFFF, 0xFFFFFFFF, 0x80000000, len(m)]))[:len(m[p:p + 4])]
        elif k == 3: del m[p:p + R.randrange(1, 9)]
        else: m[p:p] = bytes(R.randrange(256) for _ in range(R.randrange(1, 9)))
        if len(m) < 20: m += b"\0" * 20
    m[0:4] = struct.pack("<I", len(m) if R.random() < .995 else R.choice([0, 15, 2**31 - 1, 2**32 - 1]))
    return bytes(m)
def connect():
    for _ in range(100):
        try: return socket.create_connection(("127.0.0.1", port), 5)
        except OSError: time.sleep(.05)
    sys.exit(f"seed {seed}: the server is gone: " + open(root + "/log").read()[-1500:])

s, sent, closed, good, slow, bad, begin = connect(), 0, 0, 0, 0, 0, time.time()
while time.time() - begin < secs:
    m = mutate(make()); sent += 1; t0 = time.time()
    try:
        s.sendall(m)
        if m[12:16] == struct.pack("<I", 2013) and m[16] & 2: continue
        head = b""
        while len(head) < 4:
            r = s.recv(4 - len(head))
            if not r: raise ConnectionError
            head += r
        left, body = struct.unpack("<I", head)[0] - 4, b""
        while left > 0:
            r = s.recv(min(left, 1 << 20))
            if not r: raise ConnectionError
            left -= len(r); body += r
        reply = bson.decode(body[17:]); good += reply.get("ok") == 1
        if time.time() - t0 > 1: slow += 1; print("slow", round(time.time() - t0, 1), m[21:400])
    except socket.timeout: sys.exit(f"seed {seed}: HANG on {m!r}")
    except bson.errors.InvalidBSON as e: 
        if "year" not in str(e) and "date" not in str(e) and "utf-8" not in str(e) and "regular" not in str(e): bad += 1; print("bad reply", str(e)[:200], m[:300], body[:300])
    except OSError: closed += 1; s.close(); s = connect()
c = pymongo.MongoClient("127.0.0.1", port)
anyway = CodecOptions(datetime_conversion=DatetimeConversion.DATETIME_AUTO)   # what was stored may hold dates that Python has no type for
valid = [c.f.command("validate", n, codec_options=anyway)["valid"] for n in c.f.list_collection_names()]
text = open(root + "/log").read()
died = server.poll() is not None
print(f"seed {seed}: {sent} messages, {good} done, {closed} connections closed, {slow} slow, {bad} bad replies, {text.count('panicked')} internal failures, collections valid: {all(valid)}")
if "panicked" in text and "BT" in __import__("os").environ: open("/tmp/fuzzlog", "w").write(text)
if "panicked" in text: print("\n".join(sorted({l + " " + n for l, n in zip(text.split("\n"), text.split("\n")[1:]) if "panicked" in l}))[:3000])
server.terminate(); server.wait()
failed = died or "panicked" in text or not all(valid) or bad > 0
if failed: print(f"seed {seed}: FAILED, the data and the log are in {root}")
else: shutil.rmtree(root)
sys.exit(failed)
