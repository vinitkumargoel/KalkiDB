# Helpers in t-pkg-web-ci2
- decode / encode: src/web/bson.js:21, :66 - BSON to JS values and back
- show / parse / parseDoc: src/web/bson.js:130, :189, :247 - shell-style text to and from values
- decimalText / decimalBytes: src/web/bson.js:100, :113 - Decimal128 text
- hex / unhex / base64 / unbase64: src/web/bson.js:9-12
- num / size / short / many / span / since: src/web/app.js:7-13 - number, byte and duration words
- took: src/web/app.js:188 - microseconds as ms or s
- varint / deltas: tools/unicode.mjs:31-32 - varint writer for src/unicode.bin
- packed (bit packing), Pool (deduplicated lists): tools/collation.py:277, :159

Private re-implementations: none that matter across areas. tools/collation.py:18-19 (u16s/u32s) is local to it.
tests/dashboard.mjs imports bson.js (module.exports at src/web/bson.js:252) rather than copying it.
