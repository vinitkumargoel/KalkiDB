"""Clustered and time series collections have no _id_ index, so no statistics or listing may name one."""
from lab import *

s = Server()
d, bad = s.c.t, []
d.create_collection("s", timeseries={"timeField": "t"})
d.create_collection("k", clusteredIndex={"key": {"_id": 1}, "unique": True, "name": "mine"})
# nindexes of a clustered collection is 1: MongoDB counts the implicit clustered index, though not for time series
for n, want in (("s", 0), ("k", 1)):
    stats = d.command("collStats", n)
    catalog = [i["spec"]["name"] for i in next(iter(d[n].aggregate([{"$listCatalog": {}}])))["md"]["indexes"]]
    print(n, "nindexes", stats["nindexes"], "indexSizes", dict(stats["indexSizes"]), "$listCatalog", catalog)
    if stats["nindexes"] != want: bad.append(f"{n}: nindexes")
    if "_id_" in stats["indexSizes"]: bad.append(f"{n}: indexSizes")
    if "_id_" in catalog: bad.append(f"{n}: $listCatalog")
n = d.command("dbStats")["indexes"]
print("dbStats.indexes", n)
if n != 0: bad.append("dbStats.indexes")
verdict(bool(bad), ", ".join(bad) or "no _id_ index is reported")
