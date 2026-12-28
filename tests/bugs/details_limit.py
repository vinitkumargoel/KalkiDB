"""The details of many validation errors do not make a reply that the client can't take: the sum over writeErrors is bounded."""
from lab import *

s = Server()
db = s.c.t
db.create_collection("v", validator={"$jsonSchema": {"properties": {"a": {"maxLength": 1, "pattern": "^x"}}}})
try:
    db.v.insert_many([{"_id": i, "a": "b" * 4_000_000} for i in range(10)], ordered=False)
    setup("nothing was refused")
except pymongo.errors.BulkWriteError as e:
    errors = e.details["writeErrors"]
    if [x["index"] for x in errors] != list(range(10)) or {x["code"] for x in errors} != {121} or "errInfo" not in errors[0]:
        verdict(True, f"the errors are not all there: {[(x['index'], x['code'], 'errInfo' in x) for x in errors]}")
    size = len(bson.encode({"e": [{k: v for k, v in x.items() if k != "op"} for x in errors]}))   # "op" is the driver's own
    verdict(size > 17 << 20, f"{size >> 20} MB of write errors")
except (pymongo.errors.ProtocolError, pymongo.errors.ConnectionFailure) as e:
    verdict(True, f"the client gave up the reply: {e}")
