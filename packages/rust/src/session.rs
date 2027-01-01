use crate::{Client, Cursor, Error, Result};
use bson::{Bson, Document, Uuid, doc};
use std::time::{Duration, Instant};

#[derive(PartialEq, Clone, Copy)]
enum State {
    None,
    /// Its first command has yet to come.
    Starting,
    Open,
    /// It is over, and may be committed once more. Was anything in it?
    Committed(bool),
}
/// For transactions: what is done with it either all happens, or none of it.
///
/// ```no_run
/// # use kalkidb_embedded::{Client, Options, bson::{Document, doc}};
/// # let client = Client::open_with("app.data", Options { transactions: true, ..Default::default() })?;
/// let accounts = client.database("bank").collection::<Document>("accounts");
/// client.start_session().with_transaction(|s| {
///     accounts.update_with(doc! { "_id": 1 }, doc! { "$inc": { "money": -5 } }, false, doc! {}, Some(s))?;
///     accounts.update_with(doc! { "_id": 2 }, doc! { "$inc": { "money": 5 } }, false, doc! {}, Some(s))
/// })?;
/// # Ok::<(), kalkidb_embedded::Error>(())
/// ```
pub struct Session {
    client: Client,
    id: Document,
    number: i64,
    state: State,
    used: bool,
    /// Is it known how its last transaction ended?
    sure: bool,
}
/// Names of sessions that a client keeps at most.
const IDLE: usize = 1000;
impl Session {
    pub(crate) fn new(client: Client) -> Session {
        // a later transaction needs a higher number
        let (id, number) = client.0.idle().pop().unwrap_or_else(|| (doc! { "id": Uuid::new() }, 0));
        Session { client, id, number, state: State::None, used: false, sure: true }
    }
    pub fn in_transaction(&self) -> bool {
        matches!(self.state, State::Starting | State::Open)
    }
    /// What each command of the session says.
    pub(crate) fn marks(&self) -> Document {
        let mut d = doc! { "lsid": &self.id };
        if self.in_transaction() {
            d.insert("txnNumber", self.number);
            d.insert("autocommit", false);
        }
        d
    }
    pub(crate) fn apply(&mut self, client: &Client, command: &mut Document) -> Result<()> {
        if !std::sync::Arc::ptr_eq(&client.0, &self.client.0) {
            return Err(Error::Usage("a session belongs to the client that started it".into()));
        }
        self.used = true;
        command.extend(self.marks());
        if self.state == State::Starting {
            command.insert("startTransaction", true);
            self.state = State::Open;
        }
        Ok(())
    }
    pub fn start_transaction(&mut self) -> Result<()> {
        if self.in_transaction() {
            return Err(Error::Usage("a transaction is in progress already".into()));
        }
        self.number += 1;
        self.state = State::Starting;
        Ok(())
    }
    fn end(&mut self, command: &str) -> Result<()> {
        let (commits, was) = (command == "commitTransaction", self.state);
        self.state = if commits && was != State::None { State::Committed(matches!(was, State::Open | State::Committed(true))) } else { State::None };
        match was {
            State::Open => {}
            State::Committed(true) if commits => {}
            State::Starting => return Ok(()),
            State::Committed(false) if commits => return Ok(()),
            _ => return Err(Error::Usage("there is no transaction".into())),
        }
        let mut c = doc! { command: 1, "lsid": &self.id, "txnNumber": self.number, "autocommit": false };
        if self.client.0.durable {
            c.insert("writeConcern", doc! { "j": true });
        }
        let r = self.client.run("admin", c, None, None, |_| Ok(()));
        self.sure = r.is_ok() || !commits && matches!(r, Err(Error::Command { .. }));
        r
    }
    pub fn commit_transaction(&mut self) -> Result<()> {
        self.end("commitTransaction")
    }
    pub fn abort_transaction(&mut self) -> Result<()> {
        match self.end("abortTransaction") {
            // it is over already
            Err(Error::Command { .. }) => Ok(()),
            r => r,
        }
    }
    /// Runs `f` in a transaction, again if it came into conflict with another one.
    pub fn with_transaction<R>(&mut self, mut f: impl FnMut(&mut Session) -> Result<R>) -> Result<R> {
        let end = Instant::now() + Duration::from_secs(120);
        loop {
            self.start_transaction()?;
            let r = match f(self) {
                Ok(r) if self.in_transaction() => self.commit_transaction().map(|_| r),
                Err(e) => {
                    if self.in_transaction() {
                        self.abort_transaction()?;
                    }
                    Err(e)
                }
                r => r,
            };
            match r {
                Err(e) if e.is_transient() && Instant::now() < end => {}
                r => return r,
            }
        }
    }
}
impl Drop for Session {
    fn drop(&mut self) {
        if self.in_transaction() {
            _ = self.abort_transaction();
        }
        if self.used {
            _ = self.client.run("admin", doc! { "endSessions": [&self.id] }, None, None, |_| Ok(()));
        }
        let mut idle = self.client.0.idle();
        if self.sure && idle.len() < IDLE {
            idle.push((std::mem::take(&mut self.id), self.number));
        }
    }
}

/// Changes, as they happen. As an iterator it waits for the next one; closing the client ends that with an error.
pub struct ChangeStream {
    pub(crate) cursor: Cursor<Document>,
    pub(crate) wait: Option<Duration>,
    pub(crate) last: Option<Bson>,
}
impl ChangeStream {
    /// The next change, or None if there is none within the time that [`crate::Watch::max_await_time`] has set.
    pub fn try_next(&mut self) -> Result<Option<Document>> {
        let c = &mut self.cursor;
        if c.at == c.docs.len() && !c.more(self.wait)? {
            return Err(Error::Usage("the change stream has ended".into()));
        }
        let Some(d) = c.here()? else { return Ok(None) };
        let d: Document = d.try_into()?;
        self.last = d.get("_id").cloned();
        Ok(Some(d))
    }
    /// Where a later stream can go on, with the option `resumeAfter`.
    pub fn resume_token(&self) -> Option<Bson> {
        let c = &self.cursor;
        if c.at == c.docs.len() { c.token.clone().map(Bson::from).or_else(|| self.last.clone()) } else { self.last.clone() }
    }
}
impl Iterator for ChangeStream {
    type Item = Result<Document>;
    fn next(&mut self) -> Option<Result<Document>> {
        loop {
            match self.try_next() {
                Ok(None) => {}
                r => return r.transpose(),
            }
        }
    }
}
