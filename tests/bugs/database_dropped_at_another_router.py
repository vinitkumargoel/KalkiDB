"""A router that has not heard that a database was dropped lists its collections: there are none, and that is no error."""
from lab import *

bad = []
with Cluster(shards=2, routers=2) as c:
    a, b = (pymongo.MongoClient("127.0.0.1", c.servers[f"router{i}"].port, directConnection=True) for i in range(2))
    for name in ("one", "two", "three"):
        a[name].c.insert_one({"_id": 1})
        if b[name].list_collection_names() != ["c"]:
            setup("the other router does not see it")
        a.drop_database(name)
        said = attempt(b[name].list_collection_names)
        print(name, said)
        if said != []:
            bad.append(f"{name}: {said}")
verdict(bool(bad), "; ".join(bad)[:300] if bad else "an empty list")
