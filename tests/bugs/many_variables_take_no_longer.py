"""A command with tens of thousands of variables is read in a time that goes with their number, and ends at its time limit: in find, update, $lookup, $let and $merge. And extended JSON writes the names of fields so that nobody can take them for something else."""
from lab import *
from door_lab import check, done

s = Server()
c = s.c.t
c.c.insert_one({"_id": 1, "a": 1})
N = 30_000
many = {f"v{i}": 1 for i in range(N)}


def takes(what, f, most=6):
    t = time.time()
    said = attempt(f)
    t = time.time() - t
    check(t < most, f"{what}: {t:.1f} s, {str(said)[:80]}")


takes("find", lambda: c.command("find", "c", let=many, filter={"$expr": {"$eq": ["$$v0", "$$v7"]}}, maxTimeMS=5000))
takes("update", lambda: c.command("update", "c", updates=[{"q": {"_id": 1}, "u": [{"$set": {"b": "$$v5"}}]}], let=many, maxTimeMS=5000))
takes("$let", lambda: c.command("find", "c", filter={"$expr": {"$let": {"vars": {n: "$a" for n in many}, "in": {"$in": [0, [f"$${n}" for n in many]]}}}}, maxTimeMS=5000))
inner = [{"$match": {"$expr": {"$in": [1, [f"$${n}" for n in many]]}}}]
takes("$lookup", lambda: list(c.c.aggregate([{"$lookup": {"from": "c", "let": {n: "$a" for n in many}, "pipeline": inner, "as": "x"}}], maxTimeMS=5000)))
takes("$merge", lambda: list(c.c.aggregate([{"$merge": {"into": "c", "let": {n: "$a" for n in many}, "whenMatched": [{"$set": {"d": "$$v9"}}]}}], maxTimeMS=5000)))
takes("a bulk of updates", lambda: c.command("update", "c", updates=[{"q": {"_id": 1}, "u": [{"$set": {"b": "$$v5"}}]}] * 50, let=many, maxTimeMS=3000))

# the same names still hide each other as they should
one = lambda e, **let: c.command("aggregate", "c", pipeline=[{"$limit": 1}, {"$project": {"_id": 0, "x": e}}], cursor={}, let=let)["cursor"]["firstBatch"][0]["x"]
hide = {"$let": {"vars": {f"w{i}": i for i in range(20)} | {"v": 2}, "in": {"$let": {"vars": {"w3": "$$v"}, "in": ["$$w3", "$$w4", "$$v"]}}}}
check(one(hide, v=1) == [2, 4, 2] and one(["$$v", hide, "$$v"], v=1) == [1, [2, 4, 2], 1], "an inner variable hides an outer one, and only there")

r = subprocess.run([PROGRAM, "shell", f"mongodb://127.0.0.1:{s.port}/t", "--quiet", "--eval", "print(EJSON.stringify({'a\"b\\\\c': {'k\":1,\"role': [1]}}, {relaxed: false}))"], capture_output=True, text=True)
import json
try:
    said = json.loads(r.stdout)
except ValueError as e:
    said = f"{e}: {r.stdout[:200]} {r.stderr[:200]}"
check(said == {'a"b\\c': {'k":1,"role': [{"$numberInt": "1"}]}}, f"canonical extended JSON is JSON whatever the names are: {said}")
done()
