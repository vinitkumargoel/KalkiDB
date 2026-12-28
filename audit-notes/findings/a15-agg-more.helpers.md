# a15 helpers
- meta::with / give / keep / keep_apart / also / anew (src/meta.rs:161-220): carry $meta data with a document through stages.
- meta::tag / untag (src/meta.rs:180,186): append/strip a trailing field on a BSON document.
- explain::doc_of (src/explain.rs:41): one-field document. explain::normal (912): MongoDB's normal filter form. explain::hashes (922): queryHash.
- acc_parse::fixed / constant (src/acc_parse.rs:236): is an expression constant (used here).
- slide::Sorted (src/slide.rs:31): chunked sorted f64 list; slide::pair (188): the two items of an array.
- window_parse::array_partition (src/window_parse.rs:130).
- Fusion::edits / suggest (src/fusion.rs:347,331): edit distance and 'did you mean'.

Private re-implementations of generic jobs seen
- mapreduce::doc (src/mapreduce.rs:200) = explain::doc_of.
- oplog::doc(closure) (src/oplog.rs:386) is the generic BSON builder; explain.rs/mapreduce.rs often open-code begin/end.
- geonear::constant (src/geonear.rs:31) inlines acc_parse::fixed.
- window_parse UNITS (src/window_parse.rs:88) duplicates date::UNITS / Unit lengths.
- slide::strip and window::minus both subtract dates-or-numbers (src/slide.rs:171, src/window.rs:415).
