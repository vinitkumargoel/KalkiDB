"""--noscripting has to keep every way to run a client's JavaScript shut."""
from lab import *
c = Server("--noscripting").c.t
c.a.insert_one({"_id": 1, "a": 1})
f = {"body": "function() { return 1 }", "args": [], "lang": "js"}
acc = {"init": "function() { return 1 }", "accumulate": "function(s) { return s }", "accumulateArgs": [], "merge": "function(a, b) { return a }", "lang": "js"}
ways = {"$where": lambda: list(c.a.find({"$where": "true"})), "$function": lambda: list(c.a.aggregate([{"$project": {"r": {"$function": f}}}])),
        "$expr": lambda: list(c.a.find({"$expr": {"$function": f}})), "$accumulator": lambda: list(c.a.aggregate([{"$group": {"_id": 1, "r": {"$accumulator": acc}}}])),
        "mapReduce": lambda: c.command("mapReduce", "a", map="function() { emit(1, 1) }", reduce="function() { return 1 }", out={"inline": 1}),
        "update": lambda: c.a.update_one({}, [{"$set": {"r": {"$function": f}}}]), "delete": lambda: c.a.delete_one({"$where": "true"}), "count": lambda: c.command("count", "a", query={"$where": "true"}),
        "a view": lambda: (c.create_collection("v", viewOn="a", pipeline=[{"$match": {"$expr": {"$function": f}}}]), list(c.v.find()))}
ran = [n for n, w in ways.items() if not isinstance(attempt(w), str)]
verdict(ran or c.a.count_documents({}) != 1, f"scripts ran in: {ran}")
