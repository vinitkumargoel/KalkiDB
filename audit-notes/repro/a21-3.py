from _c1 import expect
refused = lambda r: "TypeError" in str(r)
expect(31003, [
    (t, "function(){return %s.prototype.toJSON.call('')}" % t, refused) for t in ("ObjectId", "NumberLong", "NumberDecimal")
])
