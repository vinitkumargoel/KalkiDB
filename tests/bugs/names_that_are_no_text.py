"""A command for a database whose name is no UTF-8 is refused, and is not run on another database."""
from lab import *

s = Server()
b = b"\0" * 5 + bson.encode({"insert": "c", "documents": [{"_id": 1}], "$db": "QQQ"}).replace(b"QQQ", b"\xff\xfeQ")
w = Wire(s.port)
w.s.sendall(struct.pack("<iiii", 16 + len(b), 1, 0, 2013) + b)
r = w.recv()
print(r)
verdict(r["ok"] == 1 or s.c.admin.c.count_documents({}) > 0, "a name that is no text was taken for another database")
