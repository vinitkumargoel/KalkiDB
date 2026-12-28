"""A type's toJSON called on something else must raise a TypeError, not panic."""
from lab import *

refused = lambda r: str(r).startswith("ERROR") and "internal error" not in str(r)
expect([
    (f"{t} on {v}", "function(){return %s.prototype.toJSON.call(%s)}" % (t, v), refused) for t in ("ObjectId", "NumberLong", "NumberDecimal") for v in ("''", "'\u00e9'", "5")
])
