//! Where a pipeline gets its documents from when that is no collection of this server: the log, or other servers.
use crate::base::err::*;
use crate::language::wish::Wish;
use crate::pipeline::{env::Env, token::Token};
use std::sync::Arc;

/// What came of asking for more.
pub enum Fed {
    /// There may be more at once.
    More,
    /// Nothing now, but something may follow.
    Dry,
    End,
}
pub trait Feed: Send {
    /// Adds some documents, one after the other.
    fn fill(&mut self, env: &mut Env, out: &mut Vec<u8>) -> Res<Fed>;
    /// So many are wanted for now. What it makes ready beyond that stays in memory until the client comes back.
    fn want(&mut self, _n: usize) {}
    /// What it gave last took the stages behind it long.
    fn slow(&mut self) {}
    /// Is each document followed by what `$meta` knows of it?
    fn tagged(&self) -> bool {
        false
    }
    /// Gives back what it can do without while the cursor waits for its client.
    fn rest(&mut self) {}
    /// About how much memory it keeps until it is asked again.
    fn holds(&self) -> usize {
        0
    }
    /// Does it go on when it has given everything?
    fn waits(&self) -> bool {
        false
    }

    // ---- change streams ----

    /// The point that has been reached.
    fn token(&self) -> Option<Token> {
        None
    }
    /// Has its collection gone, so that nothing can follow?
    fn ended(&self) -> bool {
        false
    }
    /// Are large events cut into parts elsewhere, or is a part of one no business of this pipeline?
    fn splits(&self) -> bool {
        false
    }
    /// The place where something has to happen before there is more, behind which optime, and what that has to be if it is known.
    fn watches(&self) -> Option<(&str, u64, Option<&Arc<Wish>>)> {
        None
    }
    /// Is an empty batch news for the router that waits for it?
    fn tells(&mut self, _sent: bool) -> bool {
        false
    }
}
