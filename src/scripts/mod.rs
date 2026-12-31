//! JavaScript: $where, $function, $accumulator, mapReduce and the scripts of `kalkidb shell`.
//!
//! `parse` makes a tree of the source, `compile` makes instructions of the tree, and `run` runs them on the values that `vm`
//! holds, with what `library` offers. The other layers call `function` and `program`, and get documents back from `to_bson`.
mod compile;
pub mod function;
pub mod library;
pub mod number_text;
pub mod parse;
pub mod program;
mod run;
pub mod to_bson;
pub mod vm;
