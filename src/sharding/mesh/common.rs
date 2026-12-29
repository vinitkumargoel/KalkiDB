//! What all the sets that a server speaks to have in common.
use crate::base::sys::{Event, Events};
use crate::commands::cmd::Server;
use super::clock::Clock;
use super::set::Set;
use std::sync::{Arc, Mutex, OnceLock, Weak};

/// A cursor at a member of a set that nobody will ask any more.
pub struct GivenUp {
    pub set: Arc<Set>,
    pub host: String,
    pub db: String,
    pub coll: String,
    pub id: i64,
}
pub struct Common {
    pub clock: Clock,
    pub(super) given_up: Mutex<Vec<GivenUp>>,
    /// The server that this belongs to, once it is there.
    pub(super) server: OnceLock<Weak<Server>>,
    /// Watches connections on which an answer is to come. None: this system gave none.
    answers: OnceLock<Option<Arc<Events>>>,
}
impl Common {
    pub(super) fn new(clock: Clock) -> Arc<Common> {
        Arc::new(Common { clock, given_up: Mutex::default(), server: OnceLock::new(), answers: OnceLock::new() })
    }
    /// Where a thread waits for answers and wakes the commands that wait for news.
    pub(super) fn answers(self: &Arc<Common>) -> Option<&Events> {
        let start = || {
            let events = Arc::new(Events::new(1).ok()?);
            let (all, common) = (events.clone(), Arc::downgrade(self));
            std::thread::spawn(move || {
                let mut some = [Event::NONE; 64];
                while !crate::base::stop::stopped() {
                    if all.wait(&mut some, 1000).is_ok_and(|e| !e.is_empty())
                        && let Some(s) = common.upgrade().and_then(|c| c.server.get()?.upgrade())
                    {
                        s.ring();
                    }
                }
            });
            Some(events)
        };
        self.answers.get_or_init(start).as_deref()
    }
}
