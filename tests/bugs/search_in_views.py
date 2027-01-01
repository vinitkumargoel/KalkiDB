"""A view can't begin with a search, which would leave out what the view is there for. One that was made before is refused when it is read."""
from lab import *

s = Server()
db = s.c.t
db.a.insert_many([{"_id": i, "v": [1, i / 10]} for i in range(30)])
db.a.create_search_index({"name": "v", "type": "vectorSearch", "definition": {"fields": [{"type": "vector", "path": "v", "numDimensions": 2, "similarity": "cosine"}]}})
near = {"$vectorSearch": {"index": "v", "path": "v", "queryVector": [0, 1], "limit": 3, "exact": True}}
words = {"$search": {"index": "none", "text": {"query": "zz", "path": "s"}}}
bad = []
for name, stage in (("near", near), ("words", words)):
    made = attempt(db.command, "create", name, viewOn="a", pipeline=[stage])
    got = attempt(lambda: len(list(db[name].find())))
    print(name, made, got)
    if got == 30:
        bad.append(f"the view {name} has all documents")
if [d["_id"] for d in db.a.aggregate([near])] != [29, 28, 27]:
    bad.append("the same search on the collection itself is wrong")
verdict(bool(bad), "; ".join(bad) if bad else "no view gives more than its search")
