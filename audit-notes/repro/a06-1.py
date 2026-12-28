"""collStats, dbStats and $listCatalog report an _id_ index that time series and clustered collections lack. (nindexes of a clustered one is 1 in MongoDB too: it counts the clustered index.) Argument: path of the server program. Exit 1: the bug is there, 0: fixed."""
import base64, os, shutil, socket, subprocess, sys, tempfile, time
import pymongo
from bson import Binary, SON

def port():
    for p in range(31300, 31400):
        with socket.socket() as s:
            try: s.bind(("127.0.0.1", p)); return p
            except OSError: pass
    sys.exit("no free port")

def main(c):
    d, out = c.t, []
    d.create_collection("s", timeseries={"timeField": "t"}); d.create_collection("k", clusteredIndex={"key": {"_id": 1}, "unique": True, "name": "mine"})
    for n, want in (("s", 0), ("k", 1)):
        s = d.command("collStats", n)
        listed = [i["name"] for i in d.command("listIndexes", n)["cursor"]["firstBatch"]]
        cat = [i["spec"]["name"] for i in next(iter(d[n].aggregate([{"$listCatalog": {}}])))["md"]["indexes"]]
        print(n, "nindexes", s["nindexes"], "indexSizes", dict(s["indexSizes"]), "listIndexes", listed, "$listCatalog", cat)
        if s["nindexes"] != want: out.append(f"{n}: nindexes")
        if "_id_" in s["indexSizes"]: out.append(f"{n}: indexSizes")
        if "_id_" in cat: out.append(f"{n}: $listCatalog")
    n = d.command("dbStats")["indexes"]
    print("dbStats.indexes", n)
    if n != 0: out.append("dbStats.indexes")
    return out

d, p = tempfile.mkdtemp(prefix="c4-"), port()
srv = subprocess.Popen([sys.argv[1], "--dbpath", d, "--port", str(p), "--dashboard", "off", *[]], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
try:
    c = pymongo.MongoClient("127.0.0.1", p, directConnection=True, serverSelectionTimeoutMS=20000)
    c.admin.command("ping")
    bad = main(c)
finally:
    srv.kill(); srv.wait(); shutil.rmtree(d, ignore_errors=True)
print("BUG:" if bad else "fixed", bad or "")
sys.exit(1 if bad else 0)
