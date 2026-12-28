"""Rows of a promise of which some pieces are missing, as an abort cut short leaves them, must be removed in time."""
from lab import *

with Cluster(shards=1) as c:
    part = uuid.uuid4().bytes + bytes(32) + (1).to_bytes(8, "little")
    rows = c.shards[0].config.promisedTransactions
    # pieces 1 and 2 of three: piece 0 is gone
    for i in (1, 2):
        rows.insert_one({"_id": f"{part.hex()}.{i}", "txn": Binary(part, 0), "from": bson.Timestamp(1, 1), "by": "s0", "pieces": 3, "changes": Binary(b"", 0)})
    gone = until(lambda: rows.count_documents({}) == 0, 30)
    verdict(not gone, f"{rows.count_documents({})} rows of a promise with missing pieces are left")
