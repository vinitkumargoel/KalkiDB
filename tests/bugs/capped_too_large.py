"""A document that is larger than a capped collection is refused, and the others stay."""
from lab import *

s = Server()
db = s.c.t
db.create_collection("cap", capped=True, size=4096, max=5)
db.cap.insert_many([{"_id": i} for i in range(3)])
r = attempt(db.cap.insert_one, {"_id": "big", "x": "y" * 10000})
left = [d["_id"] for d in db.cap.find({}, {"x": 0})]
print(r, left)
verdict(left != [0, 1, 2] or " 116:" not in str(r), f"left are {left}")
