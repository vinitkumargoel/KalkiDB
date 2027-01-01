"""Messages and shapes in the log files show nothing of what documents and queries hold, also where a value stands without quotes or in an odd place."""
from lab import *

s = Server("--auth", "--slowms", "0")
s.c.admin.command("createUser", "boss", pwd="pw", roles=["root"])
c = pymongo.MongoClient("127.0.0.1", s.port, username="boss", password="pw", directConnection=True).app
c.data.insert_one({"s": "HUSHVALUE"})
E = [{"$dateTrunc": {"date": "$$NOW", "unit": "$s"}}, {"$dateAdd": {"startDate": "$$NOW", "unit": "$s", "amount": 1}}, {"$dateTrunc": {"date": "$$NOW", "unit": "week", "startOfWeek": "$s"}}, {"$toUUID": "$s"}, {"$convert": {"input": "$s", "to": "$s"}},
     {"$convert": {"input": "$s", "to": "binData", "format": "$s"}}, {"$toInt": "$s"}, {"$toDate": "$s"}]
for e in E:
    attempt(lambda: list(c.data.aggregate([{"$project": {"x": e}}])))
c.texts.create_index([("body", "text")])
attempt(c.texts.insert_one, {"body": "x", "language": "HUSHVALUE"})
for q in ({"find": "data", "sort": {"a": "HUSHVALUE"}}, {"find": "data", "hint": {"HUSHkey": "HUSHVALUE"}}, {"find": "data", "collation": {"locale": "en", "strength": "HUSHVALUE"}}, {"find": "data", "readConcern": {"level": "HUSHVALUE"}}):
    attempt(c.command, q)
time.sleep(.5)
log = s.log() + "".join(open(f"{s.dir}/logs/{f}", errors="replace").read() for f in os.listdir(s.dir + "/logs"))
found = [l[:600] for l in log.split("\n") if "HUSHVALUE" in l]
print(*found[:5], sep="\n")
verdict(bool(found), f"{len(found)} lines have a value in them" if found else "no value is there")
