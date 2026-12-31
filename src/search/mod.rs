//! Atlas-style search and vector search: the definitions of search indexes, the commands that manage them, and the stages `$search`,
//! `$searchMeta`, `$vectorSearch` and `$listSearchIndexes`. See docs/search.md.
pub mod analyze;
pub mod commands;
pub mod def;
pub mod stage;
pub mod text;
pub mod vector;
