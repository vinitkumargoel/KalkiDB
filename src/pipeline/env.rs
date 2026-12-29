//! What a running pipeline knows of what is around it.
use crate::base::err::*;
use crate::engine::{exec::Run, join::Join};
use crate::storage::store::Db;
use crate::commands::cmd::Server;

pub struct Env<'a> {
    pub srv: &'a Server,
    pub db: &'a Db,
    pub run: &'a mut Run,
    pub dbname: &'a str,
    /// For the pipeline that is opened next: what the $lookup it is for has kept.
    pub(super) join: Option<&'a mut Join>,
}
impl<'a> Env<'a> {
    pub fn new(srv: &'a Server, run: &'a mut Run, dbname: &'a str) -> Env<'a> {
        Env { srv, db: &srv.db, run, dbname, join: None }
    }
    pub(super) fn again(&mut self) -> Env<'_> {
        Env { srv: self.srv, db: self.db, run: self.run, dbname: self.dbname, join: None }
    }
}
/// How many pipelines may wait for one another.
pub const NESTED: usize = 20;
pub fn too_deep<T>() -> Res<T> {
    err(MAX_SUB_PIPELINE_DEPTH_EXCEEDED, format!("Maximum number of nested sub-pipelines exceeded. Limit is {NESTED}"))
}
/// Counts the pipelines that wait for one another on this thread: views may hold more of them than their text shows.
pub struct Deep;
thread_local! {
    static DEPTH: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}
impl Deep {
    pub fn enter() -> Res<Deep> {
        if DEPTH.get() >= NESTED {
            return too_deep();
        }
        DEPTH.set(DEPTH.get() + 1);
        Ok(Deep)
    }
}
impl Drop for Deep {
    fn drop(&mut self) {
        DEPTH.set(DEPTH.get() - 1);
    }
}
