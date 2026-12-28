# a17-expr helpers
General-purpose, others might duplicate:
- show(e) src/acc.rs:704 - value as error messages print it
- many(e) src/acc.rs:687 - reads a positive 'n'; in_range(e) src/acc.rs:696 - number fits a long
- fixed(x) src/acc_parse.rs:244 - expression reads no document; constant(e) :236 - its value
- list/named/parts(..) src/ops.rs:218,238,258 - read operator arguments; fault(code,msg) :298
- List src/ops.rs:306 and array(iter) :354 - build BSON arrays (acc.rs:73 Items is a second array builder)
- end_text src/ops.rs:195; values() :201
- merge(a,b) src/expr.rs:534 - merge two documents
- path_segs src/expr.rs:306, var_name :331, bad_dollar :303; names(path) src/project.rs:117
- stamp/now/random_u64/random src/expr.rs:266,276,279,293 - time and randomness
- new_oid src/update.rs:682; seg_cmp src/update.rs:51
- add/subtract/multiply/arith src/num.rs:6-15
- percentile/rank src/percentile.rs:14,22; Sum/Moving/Spread src/sum.rs
Private re-implementations of generic jobs seen:
- system clock read: src/update.rs:689 (also exec.rs:2657, js_types.rs:58, convert_ops.rs:41)
- dotted path from segments: src/update.rs:81 joined; src/expr.rs:804 and :834 inline
- MAX_DOC: src/update.rs:13 (store.rs:53)
