# a16-geo-text helpers
General-purpose helpers defined here
- geo::short (src/geo.rs:1262, private): a float as C's %g writes it (duplicates check::shown, src/check.rs:217).
- geo::join (src/geo.rs:1953, private): sort and coalesce inclusive (u64,u64) ranges (plan.rs:1632 merges its own Range type).
- geo::EARTH (src/geo.rs:12): earth radius in metres.
- geo::flat_distance (src/geo.rs:1186, private): distance in the plane.
- geo::reach (src/geo.rs:1766): values a dotted path reaches, as geo indexes see them.
- geokeys::values (src/geokeys.rs:122, private): values of a path as an index has them, noting arrays (compare index.rs key extraction).
- text::Names (src/text.rs:535, private): string interner with open addressing.
- text::int (src/text.rs:131, private): whole part of a number clamped to i32.
- text::unicode::{delimiter, small, plain} (src/text/unicode.rs:85): MongoDB's Unicode 8 case and accent folding (collation may overlap).

Private re-implementations of generic jobs
- stem::u16_at (src/stem.rs:53): little-endian u16 read (bson has rd32).
- text/tests.rs:5 `bson()`: a small JSON-to-BSON builder for tests.
- geo.rs tests Rand (src/geo.rs:2092): xorshift random numbers for tests.
- vector.rs:54-116: BinData vector decoding, also in convert_bin.rs:161.
