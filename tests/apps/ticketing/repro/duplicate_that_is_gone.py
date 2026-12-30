"""Inside a transaction, a value that somebody else took and gave back since the transaction began: MongoDB says "conflict, try again"
(112 with TransientTransactionError), and withTransaction() then succeeds. KalkiDB must not say 11000, "duplicate key", for a value nobody has."""
from both import show
import pymongo
from pymongo.errors import PyMongoError


def tell(f):
    try: f(); return "accepted"
    except PyMongoError as e:
        d = e.details["writeErrors"][0] if (e.details or {}).get("writeErrors") else e.details or {}
        return f"{d.get('code')} {e._error_labels and sorted(e._error_labels) or ''}".strip()


def run(c):
    db = c.box; out = {}
    one = {"partialFilterExpression": {"status": "active"}, "unique": True}
    def case(name, between, mine={"_id": "mine", "user": "ann", "status": "active"}, before=(), level="snapshot"):
        db.drop_collection("holds"); db.holds.create_index("user", **one)
        if before: db.holds.insert_many([dict(b) for b in before])
        with c.start_session() as s:
            s.start_transaction(read_concern=pymongo.read_concern.ReadConcern(level))
            db.holds.count_documents({}, session=s)         # the snapshot begins here
            between(); there = db.holds.count_documents({"$or": [{"_id": mine["_id"]}, {"user": mine["user"], "status": "active"}]})
            out[f"{name} (others who have the value now: {there})"] = tell(lambda: db.holds.insert_one(dict(mine), session=s))
            if s.in_transaction: s.abort_transaction()
    ann = {"_id": "other", "user": "ann", "status": "active"}
    def txn(*steps):
        with c.start_session() as s, s.start_transaction():
            for f in steps: f(s)
    case("taken, still there", lambda: db.holds.insert_one(dict(ann)))
    case("taken and deleted, two writes", lambda: (db.holds.insert_one(dict(ann)), db.holds.delete_one({"_id": "other"})))
    case("taken and expired, two writes", lambda: (db.holds.insert_one(dict(ann)), db.holds.update_one({"_id": "other"}, {"$set": {"status": "expired"}})))
    case("taken and deleted, in one transaction", lambda: txn(lambda s: db.holds.insert_one(dict(ann), session=s), lambda s: db.holds.delete_one({"_id": "other"}, session=s)))
    case("taken and expired, in one transaction", lambda: txn(lambda s: db.holds.insert_one(dict(ann), session=s), lambda s: db.holds.update_one({"_id": "other"}, {"$set": {"status": "expired"}}, session=s)))
    case("same _id taken and deleted, two writes", lambda: (db.holds.insert_one({"_id": "mine"}), db.holds.delete_one({"_id": "mine"})))
    case("same _id taken and deleted, in one transaction", lambda: txn(lambda s: db.holds.insert_one({"_id": "mine"}, session=s), lambda s: db.holds.delete_one({"_id": "mine"}, session=s)))
    case("there before, given back since", lambda: db.holds.delete_one({"_id": "other"}), before=[ann])
    case("there before, expired since", lambda: db.holds.update_one({"_id": "other"}, {"$set": {"status": "expired"}}), before=[ann])
    case("there before, still there", lambda: None, before=[ann])
    case("there before, changed since", lambda: db.holds.update_one({"_id": "other"}, {"$set": {"x": 1}}), before=[ann])
    case("there before, given back and taken again", lambda: (db.holds.delete_one({"_id": "other"}), db.holds.insert_one({**ann, "_id": "third"})), before=[ann])
    return out


show(run)
