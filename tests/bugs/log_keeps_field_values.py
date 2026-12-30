"""The log is documented to hold 'no values of documents', and the `kalkidb logs` command bundles it to send to another person.
But a string stored in a field whose key is a pipeline-operand name (from, path, as, into, coll, db, unit, localField,
foreignField, whenMatched, distanceField, ...) is written to the slow-query log verbatim by diary/shape.rs::expression, which
treats those keys as naming a collection or a field path rather than as holding a user value."""
from lab import *

s = Server("--auth", "--slowms", "0")   # log every operation
s.c.admin.command("createUser", "boss", pwd="pw", roles=["root"])
c = pymongo.MongoClient("127.0.0.1", s.port, username="boss", password="pw", directConnection=True).app.data
c.insert_one({"_id": 1})

secrets = {}
for field in ["from", "path", "as", "into", "coll", "db", "unit", "localField", "foreignField", "whenMatched", "distanceField"]:
    secrets[field] = f"SECRET-VALUE-{field}"
    c.update_one({"_id": 1}, [{"$set": {field: secrets[field]}}])         # pipeline update
    list(c.aggregate([{"$addFields": {field: secrets[field]}}]))          # addFields
    list(c.find({}, {field: secrets[field]}))                            # projection literal

time.sleep(0.5)
log = s.log()
for d in os.listdir(s.dir + "/logs") if os.path.isdir(s.dir + "/logs") else []:
    log += open(os.path.join(s.dir, "logs", d), errors="replace").read()
found = sorted(v for v in secrets.values() if v in log)
verdict(bool(found), f"{len(found)} field values reached the log, e.g. {found[:4]}" if found else "no document values in the log")
