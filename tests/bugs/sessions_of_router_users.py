"""A session belongs to its user. At a shard those of all users of a router must not be one and the same if their ids are."""
from guarded import *

with Guarded(1) as k:
    r, router = k.r, k.servers["router0"]
    r.app.c.insert_one({"_id": "x", "secret": 1})
    r.other.c.insert_one({"_id": 0})
    k.user("alice", {"role": "readWrite", "db": "app"})
    k.user("bob", {"role": "readWrite", "db": "other"})
    alice, bob, bad = wire(router, "alice"), wire(router, "bob"), []
    # the answer to a retryable write is for whoever sent it
    s = {"lsid": lsid(), "txnNumber": Int64(1)}
    alter = {"findAndModify": "c", "query": {"_id": "x"}, "update": {"$set": {"n": 1}}, **s}
    alice.ok(alter, "app")
    if bob.run(alter, "other").get("value"):
        bad.append("bob got alice's document")
    # and a write is not done because somebody else's was
    s = {"lsid": lsid(), "txnNumber": Int64(1)}
    bob.ok({"insert": "c", "documents": [{"_id": "b"}], **s}, "other")
    a = alice.ok({"insert": "c", "documents": [{"_id": "a"}], **s}, "app")
    if a["n"] == 1 and not r.app.c.find_one({"_id": "a"}):
        bad.append("alice's insert was confirmed and never made")
    # nobody ends the transaction of another
    s = {"lsid": lsid(), "txnNumber": Int64(1), "autocommit": False}
    alice.ok({"insert": "c", "documents": [{"_id": "t"}], **s, "startTransaction": True}, "app")
    bob.run({"insert": "c", "documents": [{"_id": "t"}], **s, "startTransaction": True}, "other")
    if alice.run({"commitTransaction": 1, **s})["ok"] != 1:
        bad.append("bob ended alice's transaction")
    verdict(bool(bad), "; ".join(bad) or "the users' sessions are apart")
