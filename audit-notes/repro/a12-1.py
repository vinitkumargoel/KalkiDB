"""A block on user writes that the primary has lifted stays in force on a secondary, and shows when that one becomes primary."""
import sys
from _c6 import *
a, b = replset(sys.argv[1], 2)
a.ok({"insert": "t", "documents": [{"_id": 1}], "writeConcern": {"w": 2}}, "db")
a.ok({"setUserWriteBlockMode": 1, "global": True})
a.ok({"insert": "x", "documents": [{"_id": 1}], "writeConcern": {"w": 2}}, "admin")
a.ok({"setUserWriteBlockMode": 1, "global": False})
a.ok({"insert": "t", "documents": [{"_id": 2}], "writeConcern": {"w": 2}}, "db")
print("stepdown:", a.run({"replSetStepDown": 60}).get("ok"))
if not until(lambda: primary(b)): setup("b is not primary")
r = b.run({"insert": "t", "documents": [{"_id": 3}]}, "db"); print("insert on the new primary:", r)
verdict(bool(r.get("writeErrors") or not r.get("ok")), "user writes on the member that stepped up")
