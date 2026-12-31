//! What a running pipeline knows of what is around it.
use crate::base::err::*;
use crate::engine::{exec::Run, join::Join};
use crate::storage::store::Db;
use crate::pipeline::{elsewhere::Elsewhere, stages::info::Ask};
use std::sync::Arc;

/// The server that a pipeline runs on, as far as stages ask about it.
pub trait Host {
    /// The documents for a stage that tells about a collection.
    fn tell(&self, db: &Db, ns: &str, ask: &Ask) -> Res<Vec<u8>>;
}
pub struct Env<'a> {
    pub host: &'a dyn Host,
    pub db: &'a Arc<Db>,
    pub run: &'a mut Run,
    pub dbname: &'a str,
    /// What to ask about collections that may not be here. None: all of them are here.
    pub elsewhere: Option<&'a Arc<dyn Elsewhere>>,
    /// For the pipeline that is opened next: what the $lookup it is for has kept.
    pub(super) join: Option<&'a mut Join>,
}
impl<'a> Env<'a> {
    pub fn new(host: &'a dyn Host, db: &'a Arc<Db>, elsewhere: Option<&'a Arc<dyn Elsewhere>>, run: &'a mut Run, dbname: &'a str) -> Env<'a> {
        Env { host, db, run, dbname, elsewhere, join: None }
    }
    pub(crate) fn again(&mut self) -> Env<'_> {
        Env { host: self.host, db: self.db, run: self.run, dbname: self.dbname, elsewhere: self.elsewhere, join: None }
    }
    /// Who reads the collections, if this server doesn't do that itself.
    pub fn reader(&self) -> Option<&'a Arc<dyn Elsewhere>> {
        self.elsewhere.filter(|e| e.reads())
    }
    /// Who writes to collections, if this server doesn't do that itself.
    pub fn writer(&self) -> Option<&'a Arc<dyn Elsewhere>> {
        self.elsewhere.filter(|e| e.writes())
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
    // of the thread, because its stack is what they use up. `Deep` alone changes it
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
