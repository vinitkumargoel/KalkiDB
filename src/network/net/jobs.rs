//! What goes on beside the event loops for as long as the server runs, each on a thread of its own.
use super::Worker;
use crate::base::threads::{STACK, Vital};
use crate::commands::cmd::Server;
use crate::network::expire;
use crate::storage::{cols, vectors};
use std::io;
use std::sync::Arc;
use std::sync::atomic::Ordering::*;
use std::thread::{Builder, JoinHandle};

/// Work for a thread of its own. What the network need not know, such as replication, is given to serve() as a list of these.
pub struct Job {
    name: &'static str,
    stack: usize,
    vital: bool,
    run: Box<dyn FnOnce(&Arc<Server>) + Send>,
}
impl Job {
    pub fn new(name: &'static str, run: impl FnOnce(&Arc<Server>) + Send + 'static) -> Job {
        Job { name, stack: STACK, vital: false, run: Box::new(run) }
    }
    /// The server cannot do without it, and ends if it fails.
    pub fn vital(self) -> Job {
        Job { vital: true, ..self }
    }
    pub fn stack(self, stack: usize) -> Job {
        Job { stack, ..self }
    }
    pub(super) fn start(self, srv: &Arc<Server>) -> io::Result<JoinHandle<()>> {
        let (Job { name, stack, vital, run }, srv) = (self, srv.clone());
        Builder::new().name(name.into()).stack_size(stack).spawn(move || {
            let _vital = vital.then_some(Vital(name));
            run(&srv)
        })
    }
}
/// The jobs of every server: flushing the log, deleting what has expired, making columns, what searches for vectors use, and the files
/// of single fields (strips.rs), and what is to be done once a second.
pub(super) fn start_own(srv: &Arc<Server>, all: &[Arc<Worker>]) -> io::Result<()> {
    let loops = all.to_vec();
    let sync = Job::new("sync", move |srv| {
        srv.db.log.sync_loop(|| {
            loops.iter().filter(|w| w.parked.load(SeqCst)).for_each(|w| w.ring());
            if let Some(r) = &srv.repl {
                r.commit(srv);
            }
            if srv.db.log.gone() {
                srv.ring();
            }
        })
    });
    sync.vital().stack(256 << 10).start(srv)?;
    let expiry = Job::new("expiry", |srv| expire::run(&srv.db, &srv.expired)).vital().stack(expire::STACK).start(srv)?;
    Job::new("columns", |srv| cols::Maker::run(&srv.db, &srv.expired)).vital().start(srv)?;
    Job::new("vectors", |srv| vectors::Builder::run(&srv.db, &srv.expired)).vital().start(srv)?;
    Job::new("fields", |srv| srv.db.log.strip_loop()).start(srv)?;
    let loops = all.to_vec();
    Job::new("chores", move |srv| srv.chores(Some(expiry), || loops.iter().for_each(|w| w.ring()))).vital().start(srv)?;
    Ok(())
}
