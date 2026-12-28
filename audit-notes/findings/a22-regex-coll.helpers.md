# Helpers defined in a22 files
- unicode::or / xor / has — src/unicode.rs:49/37/62 — set operations on sorted boundary lists
- unicode::fold / cases / caseless / has_case — src/unicode.rs:173-198 — simple case folding
- unicode::property / word — src/unicode.rs:103/135 — \p{} character sets
- collation::under / current / same / spelled — src/collation.rs:391/383/403/433 — thread's collation
- Collation::key / cmp — src/collation.rs:1193/1377 — sort keys and comparison
- compress::compress / expand — src/compress.rs:74/83 — snappy, zlib, zstd
- compress::adler — src/compress.rs:671 — Adler-32 (private)
- regex::Regex::new / search / is_match — src/regex.rs:2415/2549/2638
# Private re-implementations of generic jobs
- compress::xxh64 (src/compress.rs:1438) duplicates hash::xxh64 (src/hash.rs:95)
- schema::doc (src/schema.rs:907) duplicates oplog::doc (src/oplog.rs:386)
- schema::long (src/schema.rs:530) is string::count (src/string.rs:98) on e.str_bytes()
- regex::char_at / before / char_before (src/regex.rs:1820-1843) — UTF-8 decode and step back over bytes (cf. string::width)
- compress::ld32 / ld64 / ld_end (src/compress.rs:106-117) — little-endian reads (cf. bson::rd32)
- unicode::num (src/unicode.rs:24) — LEB128 varint; compress::unsnappy (src/compress.rs:380) reads one too
