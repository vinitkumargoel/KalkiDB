"""The definition of a search index goes with its collection, however that goes."""
from lab import *
s = Server()
c, bad = s.c, []
def make(ns):
    db, coll = ns.split(".")
    c[db].create_collection(coll)
    c[db][coll].create_search_index({"name": "default", "definition": {"mappings": {"dynamic": True}}})
def left(what, want):
    n = c.config.searchIndexes.count_documents({})
    print(what, n)
    if n != want:
        bad.append(f"{n} in place of {want} after {what}")
make("a.stays")
make("a.x")
c.a.x.drop()
left("drop", 1)
make("b.x")
make("b.y")
c.drop_database("b")
left("dropDatabase", 1)
make("a.y")
c.a.z.insert_one({})
c.a.z.rename("y", dropTarget=True)
left("a rename over it", 1)
c.a.stays.rename("still")
left("a rename", 1)
if len(list(c.a.still.list_search_indexes())) != 1:
    bad.append("the index did not stay with its collection")
verdict(bad, "; ".join(bad) or "they go")
