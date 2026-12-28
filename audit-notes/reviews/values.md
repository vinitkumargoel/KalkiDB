# Review of lane values

No problems. The whole diff of the lane's files was read.

## Checked
- a18-1, a18-2, a19-1: canonical decimals read, print, compare, sort (with and without an index), convert and compute as before: about 208,000 random operations and filters, old against new. The only differences are decimals that are not canonical: they print as the zero they compare as, and results keep the zero's true exponent. So `$add` with such a zero may show more trailing zeros (`-2.75E+44` as `-2.750...0E+44`), the same number. The report names printing, converting and `multipleOf`, not arithmetic: one sentence for the PR.
- a18-4 to a18-6: the same limits and the same digits; `quad::plus`, `minus`, `times`, `over` are the old loops.
- a22-1: 44,000 random patterns with `\K`, calls from lookarounds, DEFINE and \G through $regexFind, $regexFindAll, $replaceAll and $split on the debug build: no internal error. `from <= end` always holds, so the `clamp` cannot panic (traced). 83,000 commands with ordinary patterns and options: old and new the same, error texts too.
- a22-2: only additions that saturate; the 64 kB limit has not moved.
- a22-8: only the weight; no plan changed in 83,000 explains, few of which had such schemas.
- a22-9: read, and tests/bugs/details_limit.py passes. `keep` is asked before every copy that grows with the document or the validator; `ROOM` is set anew at the start and put back on each way out. Small error details are byte for byte the same: 194,000 inserts into collections with random validators, old against new. The two fields that stand elsewhere than in MongoDB are in the lane's report.
- a16-1: a dropped table grows again in `number()`; `terms` and its numbers are not touched. text_language_switch.py skips on this build, so its time was not measured.
- a19-2, a19-3: random date strings and `%Z` offsets: old and new differ only where the old one panicked.
- geo: 88,000 queries through 2dsphere and 2d indexes, points out of bounds, NaN and infinities: no difference. `join(_, 2)` and `join(_, 1)` keep the two gaps apart.
- Vectors: `vector_parts` has the checks in the old order for both users; all errors the same. Substring and index operators: the same texts.
- The split of regex.rs: the sorted lines differ only in `use`, `mod`, `pub(super)`, headers and one `impl Regex`.
- No change to collation, unicode, bson or hash that others can see.

## Not run
Unit tests (no cargo), the speed of decimal arithmetic, zstd frames from another program (only the shared xxh64 was read).
