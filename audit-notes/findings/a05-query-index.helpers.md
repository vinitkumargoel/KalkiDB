# Helpers in a05 files
- Path::new / Path::visit, src/query.rs:72,77 - split a dotted path; call f on every value it reaches (follows arrays)
- query::seg_index, src/query.rs:663 - path part as array index (no leading zeros, <= 9 digits)
- query::whole, src/query.rs:550 - strict whole 64-bit number from a BSON value, with MongoDB's error texts
- query::count/natural/truncated (private), src/query.rs:564-584 - non-negative int32; coerce a number to i64
- query::among, src/query.rs:258 - sorted, deduplicated $in predicate
- query::regex_of, src/query.rs:312 - compile a BSON regex element
- query::is_ops, src/query.rs:301 - is this document operators (not a DBRef)?
- query::key_str, src/query.rs:87 - key bytes to &str with error
- optimize::meet, src/optimize.rs:374 - one dotted path is the other or below it
- spec::under (private), src/spec.rs:147 - path is base or below it
- spec::shown / with_version / in_spec, src/spec.rs:44-62 - render index spec into errors
- spec::flat, src/spec.rs:254 - flatten a projection to (path, keep)
- index::cut_key, src/index.rs:600 - shorten a long key with a 128-bit hash
- sorting::read / sorted / best / one, src/sorting.rs - MongoDB-ordered sort of array items
- heap::{push,replace,unheap,partial,sort}, src/heap.rs - libstdc++-compatible heap and unstable sort

# Private re-implementations of generic jobs seen
- hex: txn::hex (src/txn.rs:733, used by prepare.rs) duplicates hash::hex (src/hash.rs:91)
- BSON binary built by hand `[len_le, subtype, bytes]`: prepare.rs:103,230,260; txn.rs export; geokeys/bson.rs:1216 (no writer helper for BIN)
- SessionPart assembly: prepare.rs:371,457,697; txn.rs:206,636
- record id from key tail u32::from_be_bytes(k[len-4..]): index.rs:225,368; exec.rs:850; upkeep.rs:115,355; store.rs:2691
- auto index name "k_v_...": index.rs:54; cluster.rs:1133,1928 (identical to each other)
- test PRNG (LCG with 6364136223846793005): index.rs:657,744
- wait/poll loop with growing sleep: prepare.rs:546-557
