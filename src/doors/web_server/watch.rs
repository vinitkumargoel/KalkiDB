//! Sees to it that what a command reads ends when whoever has asked for it is gone. A connection has one thread, and while that runs a command
//! nobody looks at the socket: so one thread does it for all doors. Requests that are done before it comes round cost next to nothing.
use super::{Visit, lock};
use std::net::TcpStream;
use std::sync::atomic::{AtomicBool, Ordering::*};
use std::sync::{Arc, Condvar, Mutex, Weak};
use std::time::Duration;

const EVERY: Duration = Duration::from_millis(250);

struct Watched {
    sock: Weak<TcpStream>,
    gone: Weak<AtomicBool>,
}
#[derive(Default)]
struct All {
    list: Vec<Watched>,
    runs: bool,
}
static ALL: Mutex<All> = Mutex::new(All { list: vec![], runs: false });
static MORE: Condvar = Condvar::new();

impl Visit {
    /// Raises this flag once the other side has closed, for as long as somebody has it: a command of the session that it belongs to stops
    /// reading then, as with any other connection.
    pub fn tell_gone(&self, flag: &Arc<AtomicBool>) {
        let mut all = lock(&ALL);
        all.list.push(Watched { sock: Arc::downgrade(&self.sock), gone: Arc::downgrade(flag) });
        if all.runs {
            if all.list.len() == 1 {
                MORE.notify_one();
            }
            return;
        }
        // (without a thread the command goes on to its end, as it would without this)
        all.runs = std::thread::Builder::new().name("gone".into()).stack_size(64 << 10).spawn(watch).is_ok();
        if !all.runs {
            all.list.clear();
        }
    }
}
fn watch() {
    loop {
        std::thread::sleep(EVERY);
        let mut all = lock(&ALL);
        while all.list.is_empty() {
            all = MORE.wait(all).unwrap_or_else(|e| e.into_inner());
        }
        all.list.retain(|w| match (w.sock.upgrade(), w.gone.upgrade()) {
            (Some(s), Some(g)) if !crate::base::sys::ended(&s) => !g.load(Relaxed),
            (_, Some(g)) => {
                g.store(true, Relaxed);
                false
            }
            _ => false,
        });
    }
}
