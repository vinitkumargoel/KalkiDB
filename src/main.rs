//! KalkiDB: a small, fast database that speaks MongoDB's protocol.
//!
//! The folders are layers, lowest first: a module uses its own folder and those above it in this list, never one below it.
//! docs/architecture.md says what each owns, and a test in layers.rs sees to the order.
//!
//! The program is also the root of the library, which is built from it as a crate of its own (library/, packages/rust/engine/):
//! the compiler makes slower code of what is spread over two.
// the library leaves out what only a server or its tools do: starting, restoring, listening
#![cfg_attr(feature = "embed", allow(dead_code))]

/// What the database has to say goes to the log. `report::tell` knows where that is.
macro_rules! eprintln {
    ($($x:tt)*) => { $crate::base::report::tell(format_args!($($x)*)) };
}
mod base;
mod types;
mod regexes;
mod scripts;
mod language;
mod search;
mod storage;
mod engine;
mod pipeline;
mod commands;
mod network;
mod replication;
mod backups;
mod sharding;
mod doors;
#[cfg(not(feature = "embed"))]
mod terminal;
#[cfg(feature = "embed")]
pub mod embedded;
#[cfg(test)]
mod layers;
#[cfg(not(feature = "embed"))]
mod startup;

#[cfg(feature = "embed")]
pub use crate::embedded::embed;

// (an application that has the database inside it chooses for itself)
#[cfg(all(target_env = "musl", not(feature = "embed")))]
#[global_allocator]
static MEMORY: mimalloc::MiMalloc = mimalloc::MiMalloc;

#[cfg(not(feature = "embed"))]
fn main() {
    startup::main()
}
