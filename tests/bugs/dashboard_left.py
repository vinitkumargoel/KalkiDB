"""A dashboard command that waits is given up when its browser goes: a write that waited for an fsync lock is not carried out."""
from lab import *
import http.client

web = port()
s = Server("--dashboard", f"127.0.0.1:{web}")
s.c.t.c.insert_one({"_id": 0})
body = bson.encode({"insert": "c", "documents": [{"_id": 1}], "$db": "t"})
headers = {"Content-Type": "application/bson", "Origin": f"http://127.0.0.1:{web}"}
s.c.admin.command("fsync", 1, lock=True)
h = http.client.HTTPConnection("127.0.0.1", web, timeout=1)
try:
    h.request("POST", "/api/command", body, headers)
    setup(f"it did not wait: {h.getresponse().status}")
except TimeoutError:
    pass
h.close()
time.sleep(1)
s.c.admin.command("fsyncUnlock")
time.sleep(1)
n = s.c.t.c.count_documents({})
# one whose browser stays is still answered
h = http.client.HTTPConnection("127.0.0.1", web, timeout=20)
s.c.admin.command("fsync", 1, lock=True)
h.request("POST", "/api/command", bson.encode({"insert": "c", "documents": [{"_id": 2}], "$db": "t"}), headers)
time.sleep(1)
s.c.admin.command("fsyncUnlock")
answered = h.getresponse().status
if answered != 200 or not s.c.t.c.find_one({"_id": 2}):
    verdict(True, f"the write of a browser that waited was lost: {answered}")
verdict(n == 2, "the write of the browser that left was carried out" if n == 2 else "given up")
