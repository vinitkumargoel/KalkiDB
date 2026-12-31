//! Atlas-style search and vector search: what a definition of a search index says, how text is cut into words, and what the operators
//! of `$search` and `$vectorSearch` find and score. The stages are in pipeline/stages/search.rs, the commands in
//! commands/search_indexes.rs. See docs/search.md.
pub mod analyze;
pub mod def;
pub mod text;
pub mod vector;
