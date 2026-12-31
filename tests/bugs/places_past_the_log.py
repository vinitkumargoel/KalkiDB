"""No member can have more of the log than the primary: a place beyond its end must not count for w: "majority"."""
import datetime
from guarded import *

s = guarded_set(3)
w = wire(s[0])
w.ok({"insert": "c", "documents": [{"_id": 0}], "writeConcern": {"w": 3}}, "app")
term = w.ok({"replSetGetStatus": 1})["term"]
far = {"ts": bson.Timestamp(int(time.time()) + 1000, 1), "t": Int64(term), "w": datetime.datetime.now()}
member_wire(s[0]).run({"replSetUpdatePosition": 1, "term": Int64(term), "at": [{"id": i, "applied": far, "durable": far} for i in (1, 2)]})
s[1].kill()
s[2].kill()
r = w.run({"insert": "c", "documents": [{"_id": 1}], "writeConcern": {"w": "majority", "wtimeout": 2000}}, "app")
at = w.ok({"replSetGetStatus": 1})["optimes"]
bad = r["ok"] == 1 and not r.get("writeConcernError")
verdict(bad, f"w: majority was confirmed with both other members down; committed {at['lastCommittedOpTime']['ts']}, the log ends at {at['appliedOpTime']['ts']}" if bad else "not confirmed")
