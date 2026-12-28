"""The dashboard goes on with a command that waits although the browser has gone: a write during an fsync lock is still carried out."""
from _c1 import *
import http.client
P = 31030
server(P, dashboard="127.0.0.1:31031")
c = pymongo.MongoClient("127.0.0.1", P, directConnection=True)
c.t.c.insert_one({"_id": 0})
c.admin.command("fsync", 1, lock=True)
body = bson.encode({"insert": "c", "documents": [{"_id": 1}], "$db": "t"})
h = http.client.HTTPConnection("127.0.0.1", 31031, timeout=1)
try:
    h.request("POST", "/api/command", body, {"Content-Type": "application/bson", "Origin": "http://127.0.0.1:31031"})
    print("answered", h.getresponse().status)
    sys.exit('it did not wait')
except TimeoutError:
    pass
h.close()
time.sleep(1)
c.admin.command("fsyncUnlock")
time.sleep(1)
n = c.t.c.count_documents({})
print("BUG: the write of the browser that left was carried out" if n == 2 else "ok")
sys.exit(n == 2)
