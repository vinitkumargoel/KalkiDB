//! Replica sets. What a member knows is one `State` behind one lock, and each thread that runs for as long as the server does has one task:
//!
//! - `look`: takes up configurations, stands for election, and hands over (`election`, `membership`, `handover`, `health`).
//! - `pull`: copies records from another member and makes their changes (`replay`), goes back (`rollback`), or copies everything (`first_copy`, `copied`).
//! - `report`: tells that member how far this one has got. The primary works out what a majority has (`progress`).
//! - `heartbeat`: one thread for each of the others.
//! - `health::watch`: ends the server if its disk hangs.
//!
//! Commands of clients and of other members come in on the server's own threads: `commands`, `status`, `serve`.
mod again;
mod commands;
pub mod config;
mod copied;
mod election;
mod first_copy;
mod handover;
mod health;
mod heartbeat;
mod kept;
mod look;
pub mod member;
mod membership;
mod progress;
pub mod pull;
pub mod records;
pub mod repl;
pub mod replay;
mod report;
pub mod role;
mod rollback;
mod serve;
mod state;
mod status;
