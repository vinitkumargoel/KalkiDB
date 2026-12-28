# a18 general helpers
- rd32 / rd64, src/bson.rs:36,39: little-endian u32/u64 from a slice
- memchr / nul, src/bson.rs:44,69: find a byte / the NUL; same_bytes :49 short equality
- validate / validate_sent, src/bson.rs:201: check a BSON document
- iter / get / get_path / opt_doc,bool,int,str, src/bson.rs:162,316,352,367: read documents
- El::whole / as_i64 / truthy, src/bson.rs:486-546: option values as numbers/bools
- hash_bytes / hash_secret, src/bson.rs:875,900; random_bytes<N> :918 (kernel randomness)
- Write trait (BSON building) src/bson.rs:927; idx :1002 (array index keys); V::array :1183 (unbudgeted; ops::array ops.rs:354 is the budgeted one)
- Dec (decimal128), src/dec.rs: read/bytes/parse/from_f64
- put_hex / unhex, src/convert_bin.rs:227,234; put_uuid/read_uuid :242; put_base64/read_base64 :261
- read_f64 / read_dec, src/convert.rs:226,319: parse numbers as MongoDB does; put_text :109: any value as text

# private re-implementations seen (by grep, outside a18 unless said)
- src/expr.rs:284 calls libc::getrandom itself instead of bson::random_bytes
- src/schema.rs:494 and src/show.rs:89 decode decimal128 bits (see a18-2)
- src/convert_ops.rs:41 own now-in-ms (a18-7); src/update.rs:689 epoch seconds
- src/compress.rs:107, src/runs.rs:220 local LE u32 reads
