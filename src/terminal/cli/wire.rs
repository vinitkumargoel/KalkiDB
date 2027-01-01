//! The connection of one operation, and what may go over it.
use crate::terminal::cli::{Done, Fail, READ_ONLY, SECONDS, SIGN_IN, UNREACHABLE, check, fail, help, usage};
use crate::terminal::client::{Client, Options};
use crate::types::bson::*;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Where the command line says that the server is
pub struct Place {
    options: Options,
    /// --db
    pub db: Option<String>,
}
impl Place {
    /// Takes the options about the connection out of the arguments.
    pub fn take(args: &mut Vec<String>) -> Done<Place> {
        let mut options = Options::take(args).or_else(usage)?;
        options.done().or_else(usage)?;
        options.app = "kalkidb cli".into();
        // nobody may be there to type it
        if options.needs_password() {
            return usage("the user has no password: put it into the address in KALKIDB_URI, into KALKIDB_PASSWORD, or into a file for --passwordFile");
        }
        Ok(Place { options, db: None })
    }
}

/// When to stop waiting for an answer. (The connection asks this through a function that knows nothing of its caller.)
static END: Mutex<Option<Instant>> = Mutex::new(None);
fn in_time() -> bool {
    END.lock().unwrap().is_none_or(|t| Instant::now() < t)
}
/// The server ends an operation that takes too long. If it doesn't answer at all, it is given up so much later.
const GRACE: u64 = 10;

pub struct Wire {
    place: Place,
    read_only: bool,
    /// --timeout, and what holds for reads without it
    seconds: Option<u64>,
    most: Option<u64>,
    link: Option<Client>,
}
impl Wire {
    pub fn new(place: Place, read_only: bool, seconds: Option<u64>, verb: &help::Verb) -> Done<Wire> {
        if seconds.is_some_and(|s| !(1..=1_000_000).contains(&s)) {
            return usage("--timeout needs a number of seconds from 1");
        }
        // what `run` and `batch` send may be anything, so only the user can say how long it may take
        let most = (!verb.writes && !matches!(verb.name, "run" | "batch")).then_some(SECONDS);
        Ok(Wire { place, read_only, seconds, most, link: None })
    }
    /// The database of --db, and that or the one of the address.
    pub fn given(&self) -> Option<&str> {
        self.place.db.as_deref()
    }
    pub fn db(&self) -> Option<&str> {
        self.given().or(self.place.options.db.as_deref())
    }
    pub fn address(&self) -> &str {
        self.link.as_ref().map_or("", |c| &c.host)
    }
    /// Refuses what would change something when only reading is allowed.
    pub fn allowed(&self, d: &[u8]) -> Done<()> {
        if self.read_only && !check::reads(d) {
            let name = iter(d).next().map_or(String::new(), |e| e.text_key());
            return Err(fail(READ_ONLY, "ReadOnly", format!("{name} can change something, and --readOnly or KALKIDB_READ_ONLY forbids that. Nothing was changed")));
        }
        Ok(())
    }
    /// Makes a new connection for the next command.
    pub fn afresh(&mut self) {
        self.link = None;
    }
    /// Sends a command and gives back the answer. One that says "ok: 0" is an error.
    pub fn call(&mut self, db: &str, d: &[u8]) -> Done<Vec<u8>> {
        self.allowed(d)?;
        let unreachable = |msg| fail(UNREACHABLE, "Unreachable", msg);
        if self.link.is_none() {
            let mut c = Client::connect(self.place.options.clone()).map_err(|e| if e.code == crate::base::err::HOST_UNREACHABLE { unreachable(e.msg) } else { Fail { exit: SIGN_IN, ..e.into() } })?;
            c.go = in_time;
            self.link = Some(c);
        }
        // an aggregation that writes is a write, whose end nobody but the user sets
        let seconds = self.seconds.or(self.most.filter(|_| check::reads(d)));
        *END.lock().unwrap() = seconds.map(|s| Instant::now() + Duration::from_secs(s + GRACE));
        let body = self.dressed(d, seconds);
        let r = self.link.as_mut().unwrap().run(db, &body).map_err(|e| unreachable(if in_time() { e.msg } else { format!("the server gave no answer in {} seconds", seconds.unwrap_or(0) + GRACE) }))?;
        if opt_bool(&r, "ok", false) { Ok(r) } else { Err(Fail::told(&r)) }
    }
    /// The command with the time it may take, and the concerns of the address where it has none of its own.
    fn dressed(&self, d: &[u8], seconds: Option<u64>) -> Vec<u8> {
        const WRITES: &[&str] = &["insert", "update", "delete", "findAndModify", "bulkWrite", "create", "createIndexes", "drop", "dropIndexes", "dropDatabase", "renameCollection", "collMod", "commitTransaction"];
        const LEVEL: &[&str] = &["find", "aggregate", "count", "distinct"];
        let name = iter(d).next().map_or(String::new(), |e| e.text_key());
        let has = |k: &str| get(d, k.as_bytes()).is_some();
        let (whole, first) = (has("autocommit"), has("startTransaction"));
        let o = &self.place.options;
        doc(|out| {
            iter(d).for_each(|e| out.el(&e));
            if let Some(s) = seconds.filter(|_| !has("maxTimeMS") && !matches!(&name[..], "getMore" | "killCursors" | "abortTransaction" | "commitTransaction")) {
                out.i64("maxTimeMS", s as i64 * 1000);
            }
            if let Some(l) = o.level.as_ref().filter(|_| !has("readConcern") && (first || !whole && LEVEL.contains(&&name[..]))) {
                out.doc("readConcern", &doc(|o| o.str("level", l)));
            }
            let writes = WRITES.contains(&&name[..]) || name == "aggregate" && !check::reads(d);
            if let Some(c) = o.concern.as_ref().filter(|_| writes && !has("writeConcern") && (!whole || name == "commitTransaction")) {
                out.doc("writeConcern", c);
            }
        })
    }
}
