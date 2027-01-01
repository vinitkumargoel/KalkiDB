//! KalkiDB inside your program: MongoDB's queries on a local directory, without a server.
//!
//! ```
//! use kalkidb_embedded::{Client, bson::doc};
//! use serde::{Deserialize, Serialize};
//!
//! #[derive(Serialize, Deserialize)]
//! struct Bird {
//!     name: String,
//!     legs: i32,
//! }
//! # let dir = std::env::temp_dir().join(format!("kalkidb-doc-{}", std::process::id()));
//! let client = Client::open(&dir)?;
//! let birds = client.database("shore").collection::<Bird>("birds");
//! birds.insert_one(&Bird { name: "heron".into(), legs: 2 })?;
//! for bird in birds.find(doc! { "legs": 2 }).sort(doc! { "name": 1 }).run()? {
//!     println!("{}", bird?.name);
//! }
//! # client.close(); std::fs::remove_dir_all(dir)?;
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! Calls wait for their answer. They are short, as a rule a few microseconds; in an async program, give those that may take long to
//! `spawn_blocking`. A [`Client`] and what comes from it can be cloned, and used by any number of threads.
pub use bson;
use bson::{Bson, Document, RawDocument, doc, oid::ObjectId};
use kalkidb_engine::embed;
use serde::{Serialize, de::DeserializeOwned};
use std::cell::RefCell;
use std::marker::PhantomData;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

mod error;
mod session;
pub use error::{Error, Result, WriteError};
pub use session::{ChangeStream, Session};

/// The most that one command takes: documents or statements, and bytes.
const MOST: usize = 100_000;
const MUCH: usize = 47_000_000;

/// How to open a database.
#[derive(Clone, Copy, Default, Debug)]
pub struct Options {
    /// Also have transactions and change streams. They need a log of all changes, up to 990 MB of it. The directory remembers this.
    pub transactions: bool,
    /// Each write waits until it is on disk, so that it survives a power cut. Without, that is so 0.1 seconds later; the end of the
    /// program alone loses nothing either way.
    pub durable: bool,
}
struct Inner {
    db: embed::Database,
    durable: bool,
    /// Names and last numbers of sessions that have ended, for the next ones: the database remembers each for a while.
    idle: std::sync::Mutex<Vec<(Document, i64)>>,
}
impl Inner {
    fn idle(&self) -> std::sync::MutexGuard<'_, Vec<(Document, i64)>> {
        self.idle.lock().unwrap_or_else(|e| e.into_inner())
    }
}
/// A database in a directory. It closes when the last clone is gone.
#[derive(Clone)]
pub struct Client(Arc<Inner>);

impl Client {
    /// Opens the directory, which is made if it is not there. One process at a time can have it open.
    pub fn open(dir: impl AsRef<Path>) -> Result<Client> {
        Client::open_with(dir, Options::default())
    }
    pub fn open_with(dir: impl AsRef<Path>, options: Options) -> Result<Client> {
        let db = embed::Database::open(dir, embed::Options { transactions: options.transactions })?;
        Ok(Client(Arc::new(Inner { db, durable: options.durable, idle: Default::default() })))
    }
    pub fn database(&self, name: &str) -> Database {
        Database { client: self.clone(), name: name.into() }
    }
    pub fn list_database_names(&self) -> Result<Vec<String>> {
        let r = self.database("admin").run_command(doc! { "listDatabases": 1, "nameOnly": true })?;
        Ok(r.get_array("databases").into_iter().flatten().filter_map(|d| Some(d.as_document()?.get_str("name").ok()?.to_string())).collect())
    }
    /// For transactions.
    pub fn start_session(&self) -> Session {
        Session::new(self.clone())
    }
    /// The changes in all databases. Needs [`Options::transactions`].
    pub fn watch(&self, pipeline: impl IntoIterator<Item = Document>) -> Watch {
        Watch { on: self.database("admin"), coll: Bson::Int32(1), stage: doc! { "allChangesForCluster": true }, pipeline: pipeline.into_iter().collect(), wait: None }
    }
    /// Waits until everything written so far is on disk.
    pub fn flush(&self) -> Result<()> {
        self.0.db.flush().map_err(Error::Closed)
    }
    /// Closes the database now, for all clones. What waits is interrupted.
    pub fn close(&self) {
        self.0.db.close();
    }

    /// Runs a command, and gives the raw reply to `f` if it is not an error.
    fn run<R>(&self, db: &str, mut command: Document, session: Option<&mut Session>, list: Option<(&str, &[u8])>, f: impl FnOnce(&RawDocument) -> Result<R>) -> Result<R> {
        thread_local!(static BUFFERS: RefCell<(Vec<u8>, Vec<u8>)> = const { RefCell::new((vec![], vec![])) });
        command.insert("$db", db);
        if let Some(s) = session {
            s.apply(self, &mut command)?;
        }
        // none where the thread is ending and drops a cursor or a session that it kept
        let kept = BUFFERS.try_with(|b| b.take());
        let ending = kept.is_err();
        let (mut sent, mut reply) = kept.unwrap_or_default();
        sent.clear();
        reply.clear();
        command.to_writer(&mut sent)?;
        if ending {
            // what the engine keeps for each thread is gone as well, so another one does it
            std::thread::scope(|s| _ = s.spawn(|| self.0.db.handle(&sent, list, embed::Pace::Any, &mut reply)).join());
        } else {
            self.0.db.handle(&sent, list, embed::Pace::Any, &mut reply);
        }
        let r = (|| {
            let d = RawDocument::from_bytes(&reply)?;
            let ok = match d.get("ok")? {
                Some(bson::RawBsonRef::Double(x)) => x != 0.0,
                _ => false,
            };
            if ok { f(d) } else { Err(Error::of(d.try_into()?)) }
        })();
        if reply.capacity() < 1 << 20 {
            _ = BUFFERS.try_with(|b| b.replace((sent, reply)));
        }
        r
    }
}

#[derive(Clone)]
pub struct Database {
    client: Client,
    name: String,
}
impl Database {
    pub fn name(&self) -> &str {
        &self.name
    }
    /// A collection of values of type T. `Document` takes any.
    pub fn collection<T>(&self, name: &str) -> Collection<T> {
        Collection { db: self.clone(), name: name.into(), of: PhantomData }
    }
    /// Runs any command of MongoDB.
    pub fn run_command(&self, command: Document) -> Result<Document> {
        self.client.run(&self.name, command, None, None, |r| Ok(r.try_into()?))
    }
    /// The same within a session, for transactions.
    pub fn run_command_in(&self, command: Document, session: &mut Session) -> Result<Document> {
        self.client.run(&self.name, command, Some(session), None, |r| Ok(r.try_into()?))
    }
    pub fn create_collection(&self, name: &str, options: Document) -> Result<()> {
        let mut c = doc! { "create": name };
        c.extend(options);
        self.run_command(c).map(drop)
    }
    pub fn list_collection_names(&self) -> Result<Vec<String>> {
        let c = Cursor::<Document>::open(self, doc! { "listCollections": 1, "nameOnly": true, "cursor": {} }, None)?;
        c.map(|d| Ok(d?.get_str("name").unwrap_or_default().to_string())).collect()
    }
    pub fn drop(&self) -> Result<()> {
        self.run_command(doc! { "dropDatabase": 1 }).map(drop)
    }
    /// The changes in this database. Needs [`Options::transactions`].
    pub fn watch(&self, pipeline: impl IntoIterator<Item = Document>) -> Watch {
        Watch { on: self.clone(), coll: Bson::Int32(1), stage: doc! {}, pipeline: pipeline.into_iter().collect(), wait: None }
    }
}

pub struct Collection<T> {
    db: Database,
    name: String,
    of: PhantomData<fn() -> T>,
}
impl<T> Clone for Collection<T> {
    fn clone(&self) -> Self {
        Collection { db: self.db.clone(), name: self.name.clone(), of: PhantomData }
    }
}
/// What an update did.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct UpdateResult {
    pub matched: u64,
    pub modified: u64,
    /// The `_id` of the document that an upsert made.
    pub upserted_id: Option<Bson>,
}

impl<T> Collection<T> {
    pub fn name(&self) -> &str {
        &self.name
    }
    fn write(&self, name: &str, list: &str, items: &[u8], session: Option<&mut Session>) -> Result<Document> {
        let mut c = doc! { name: &self.name };
        if self.db.client.0.durable && !session.as_ref().is_some_and(|s| s.in_transaction()) {
            c.insert("writeConcern", doc! { "j": true });
        }
        self.db.client.run(&self.db.name, c, session, Some((list, items)), |r| {
            let r: Document = r.try_into()?;
            match r.get_array("writeErrors") {
                Ok(e) => Err(Error::Write { errors: e.iter().filter_map(|e| WriteError::of(e.as_document()?)).collect(), done: number(&r, "n") }),
                Err(_) => Ok(r),
            }
        })
    }
    fn change(&self, name: &str, list: &str, statement: Document, session: Option<&mut Session>) -> Result<Document> {
        self.write(name, list, &statement.to_vec()?, session).map_err(Error::single)
    }
    fn update(&self, filter: Document, update: Bson, multi: bool, options: Document, session: Option<&mut Session>) -> Result<UpdateResult> {
        let mut u = doc! { "q": filter, "u": update, "multi": multi };
        u.extend(options);
        let r = self.change("update", "updates", u, session)?;
        let upserted_id = r.get_array("upserted").ok().and_then(|a| a.first()?.as_document()?.get("_id").cloned());
        Ok(UpdateResult { matched: number(&r, "n") - upserted_id.is_some() as u64, modified: number(&r, "nModified"), upserted_id })
    }
    /// Changes the first document that matches: `doc! { "$set": { .. } }`.
    pub fn update_one(&self, filter: Document, update: impl Into<Update>) -> Result<UpdateResult> {
        self.update_with(filter, update, false, doc! {}, None)
    }
    pub fn update_many(&self, filter: Document, update: impl Into<Update>) -> Result<UpdateResult> {
        self.update_with(filter, update, true, doc! {}, None)
    }
    /// With MongoDB's options for an update: `upsert`, `arrayFilters`, `hint`, `collation`, `sort`.
    pub fn update_with(&self, filter: Document, update: impl Into<Update>, multi: bool, options: Document, session: Option<&mut Session>) -> Result<UpdateResult> {
        let u = update.into().0;
        if u.as_document().is_some_and(|d| d.keys().next().is_none_or(|k| !k.starts_with('$'))) {
            return Err(Error::Usage("an update needs operators such as $set; replace_one takes a whole document".into()));
        }
        self.update(filter, u, multi, options, session)
    }
    pub fn delete_one(&self, filter: Document) -> Result<u64> {
        self.delete_with(filter, false, doc! {}, None)
    }
    pub fn delete_many(&self, filter: Document) -> Result<u64> {
        self.delete_with(filter, true, doc! {}, None)
    }
    pub fn delete_with(&self, filter: Document, multi: bool, options: Document, session: Option<&mut Session>) -> Result<u64> {
        let mut d = doc! { "q": filter, "limit": !multi as i32 };
        d.extend(options);
        Ok(number(&self.change("delete", "deletes", d, session)?, "n"))
    }
    pub fn count_documents(&self, filter: Document) -> Result<u64> {
        let c = doc! { "aggregate": &self.name, "pipeline": [{ "$match": filter }, { "$group": { "_id": 1, "n": { "$sum": 1 } } }], "cursor": {} };
        Ok(Cursor::<Document>::open(&self.db, c, None)?.next().transpose()?.map_or(0, |d| number(&d, "n")))
    }
    /// The number of all documents, without looking at them.
    pub fn estimated_document_count(&self) -> Result<u64> {
        Ok(number(&self.db.run_command(doc! { "count": &self.name })?, "n"))
    }
    pub fn distinct(&self, field: &str, filter: Document) -> Result<Vec<Bson>> {
        let mut r = self.db.run_command(doc! { "distinct": &self.name, "key": field, "query": filter })?;
        Ok(match r.remove("values") {
            Some(Bson::Array(a)) => a,
            _ => vec![],
        })
    }
    /// The results of a pipeline, as documents. [`Cursor::with_type`] makes something else of them.
    pub fn aggregate(&self, pipeline: impl IntoIterator<Item = Document>) -> Result<Cursor<Document>> {
        self.aggregate_with(pipeline, doc! {}, None)
    }
    pub fn aggregate_with(&self, pipeline: impl IntoIterator<Item = Document>, options: Document, session: Option<&mut Session>) -> Result<Cursor<Document>> {
        let mut c = doc! { "aggregate": &self.name, "pipeline": pipeline.into_iter().collect::<Vec<_>>(), "cursor": {} };
        c.extend(options);
        Cursor::open(&self.db, c, session)
    }
    /// Makes an index, unless it is there: `create_index(doc! { "name": 1 }, doc! { "unique": true })`. Returns its name.
    pub fn create_index(&self, keys: Document, options: Document) -> Result<String> {
        let name = options.get_str("name").map(String::from).unwrap_or_else(|_| {
            let parts = keys.iter().map(|(k, v)| match v {
                Bson::String(s) => format!("{k}_{s}"),
                v => format!("{k}_{v}"),
            });
            parts.collect::<Vec<_>>().join("_")
        });
        let mut i = doc! { "key": keys, "name": &name };
        i.extend(options);
        self.db.run_command(doc! { "createIndexes": &self.name, "indexes": [i] })?;
        Ok(name)
    }
    pub fn drop_index(&self, name: &str) -> Result<()> {
        self.db.run_command(doc! { "dropIndexes": &self.name, "index": name }).map(drop)
    }
    pub fn list_indexes(&self) -> Result<Cursor<Document>> {
        Cursor::open(&self.db, doc! { "listIndexes": &self.name, "cursor": {} }, None)
    }
    pub fn rename(&self, to: &str) -> Result<Collection<T>> {
        let db = &self.db.name;
        self.db.client.database("admin").run_command(doc! { "renameCollection": format!("{db}.{}", self.name), "to": format!("{db}.{to}") })?;
        Ok(self.db.collection(to))
    }
    pub fn drop(&self) -> Result<()> {
        self.db.run_command(doc! { "drop": &self.name }).map(drop)
    }
    /// The changes in this collection, as they happen. Needs [`Options::transactions`].
    pub fn watch(&self, pipeline: impl IntoIterator<Item = Document>) -> Watch {
        Watch { on: self.db.clone(), coll: self.name.clone().into(), stage: doc! {}, pipeline: pipeline.into_iter().collect(), wait: None }
    }
}
impl<T: Serialize> Collection<T> {
    /// Stores a value. Returns its `_id`, which is a new ObjectId if it has none.
    pub fn insert_one(&self, value: &T) -> Result<Bson> {
        self.insert_one_in(value, None)
    }
    pub fn insert_one_in(&self, value: &T, session: Option<&mut Session>) -> Result<Bson> {
        let mut b = vec![];
        let id = encode(value, &mut b)?;
        self.write("insert", "documents", &b, session).map_err(Error::single)?;
        Ok(id)
    }
    /// Stores several values. An error ends it: [`Error::Write`] says which value it was, and those before it are stored.
    pub fn insert_many<'a>(&self, values: impl IntoIterator<Item = &'a T>) -> Result<Vec<Bson>>
    where
        T: 'a,
    {
        self.insert_many_in(values, None)
    }
    pub fn insert_many_in<'a>(&self, values: impl IntoIterator<Item = &'a T>, mut session: Option<&mut Session>) -> Result<Vec<Bson>>
    where
        T: 'a,
    {
        let (mut ids, mut before, mut b): (Vec<Bson>, usize, Vec<u8>) = (vec![], 0, vec![]);
        let mut send = |b: &[u8], before: usize| {
            self.write("insert", "documents", b, session.as_deref_mut()).map(drop).map_err(|e| match e {
                Error::Write { mut errors, done } => {
                    errors.iter_mut().for_each(|e| e.index += before);
                    Error::Write { errors, done: done + before as u64 }
                }
                e => e,
            })
        };
        for v in values {
            let at = b.len();
            let id = encode(v, &mut b)?;
            if ids.len() - before == MOST || at > 0 && b.len() > MUCH {
                send(&b[..at], before)?;
                b.drain(..at);
                before = ids.len();
            }
            ids.push(id);
        }
        if !b.is_empty() {
            send(&b, before)?;
        }
        Ok(ids)
    }
    /// Puts a value in the place of the first document that matches.
    pub fn replace_one(&self, filter: Document, value: &T) -> Result<UpdateResult> {
        self.replace_with(filter, value, doc! {}, None)
    }
    pub fn replace_with(&self, filter: Document, value: &T, options: Document, session: Option<&mut Session>) -> Result<UpdateResult> {
        let value = bson::serialize_to_bson(value)?;
        if value.as_document().is_some_and(|d| d.keys().next().is_some_and(|k| k.starts_with('$'))) {
            return Err(Error::Usage("a replacement is a whole document; update_one takes operators such as $set".into()));
        }
        self.update(filter, value, false, options, session)
    }
}
impl<T: DeserializeOwned> Collection<T> {
    /// Finds documents: `birds.find(doc! { "legs": 2 }).sort(doc! { "name": 1 }).limit(10).run()?`
    pub fn find(&self, filter: Document) -> Find<'_, T> {
        Find { on: self, command: doc! { "find": &self.name, "filter": filter }, session: None }
    }
    pub fn find_one(&self, filter: Document) -> Result<Option<T>> {
        self.find(filter).first()
    }
    fn find_and(&self, filter: Document, what: Document, options: Document, session: Option<&mut Session>) -> Result<Option<T>> {
        let mut c = doc! { "findAndModify": &self.name, "query": filter };
        c.extend(what);
        c.extend(options);
        if self.db.client.0.durable && !session.as_ref().is_some_and(|s| s.in_transaction()) {
            c.insert("writeConcern", doc! { "j": true });
        }
        self.db.client.run(&self.db.name, c, session, None, |r| match r.get("value")? {
            Some(bson::RawBsonRef::Document(d)) => Ok(Some(bson::deserialize_from_slice(d.as_bytes())?)),
            _ => Ok(None),
        })
    }
    /// Changes a document and returns it as it was, or with `"new": true` among MongoDB's options for `findAndModify` as it is then.
    pub fn find_one_and_update(&self, filter: Document, update: impl Into<Update>, options: Document) -> Result<Option<T>> {
        self.find_and(filter, doc! { "update": update.into().0 }, options, None)
    }
    pub fn find_one_and_delete(&self, filter: Document, options: Document) -> Result<Option<T>> {
        self.find_and(filter, doc! { "remove": true }, options, None)
    }
}

/// An update: a document with operators, or the stages of a pipeline.
pub struct Update(Bson);
impl From<Document> for Update {
    fn from(d: Document) -> Update {
        Update(d.into())
    }
}
impl From<Vec<Document>> for Update {
    fn from(stages: Vec<Document>) -> Update {
        Update(stages.into())
    }
}

/// A query that has yet to run.
#[must_use = "it does nothing before run() or first()"]
pub struct Find<'a, T> {
    on: &'a Collection<T>,
    command: Document,
    session: Option<&'a mut Session>,
}
impl<'a, T: DeserializeOwned> Find<'a, T> {
    /// Any other option of MongoDB's command `find`.
    pub fn option(mut self, name: &str, value: impl Into<Bson>) -> Self {
        self.command.insert(name, value);
        self
    }
    pub fn sort(self, by: Document) -> Self {
        self.option("sort", by)
    }
    pub fn skip(self, n: u32) -> Self {
        self.option("skip", n as i64)
    }
    /// 0: no limit.
    pub fn limit(self, n: u32) -> Self {
        self.option("limit", n as i64)
    }
    pub fn projection(self, fields: Document) -> Self {
        self.option("projection", fields)
    }
    pub fn session(mut self, s: &'a mut Session) -> Self {
        self.session = Some(s);
        self
    }
    pub fn run(self) -> Result<Cursor<T>> {
        Cursor::open(&self.on.db, self.command, self.session)
    }
    pub fn first(mut self) -> Result<Option<T>> {
        self.command.insert("limit", 1);
        self.command.insert("singleBatch", true);
        self.run()?.next().transpose()
    }
}

/// What a query finds, fetched as it is asked for.
pub struct Cursor<T> {
    db: Database,
    /// Documents one after the other, and how far they have been read.
    docs: Vec<u8>,
    at: usize,
    id: i64,
    ns: String,
    size: Option<Bson>,
    /// What every command of its transaction needs.
    marks: Document,
    token: Option<Document>,
    of: PhantomData<fn() -> T>,
}
impl<T> Cursor<T> {
    fn open(db: &Database, command: Document, mut session: Option<&mut Session>) -> Result<Cursor<T>> {
        let size = command.get("batchSize").or_else(|| command.get_document("cursor").ok()?.get("batchSize")).cloned();
        let mut c = Cursor { db: db.clone(), docs: vec![], at: 0, id: 0, ns: String::new(), size, marks: doc! {}, token: None, of: PhantomData };
        c.fetch(&db.name, command, session.as_deref_mut())?;
        if let Some(s) = session {
            c.marks = s.marks();
        }
        Ok(c)
    }
    fn fetch(&mut self, db: &str, command: Document, session: Option<&mut Session>) -> Result<()> {
        let client = self.db.client.clone();
        client.run(db, command, session, None, |r| {
            self.docs.clear();
            self.at = 0;
            for x in r.get_document("cursor").map_err(|e| Error::Bson(e.to_string()))? {
                match x? {
                    (k, bson::RawBsonRef::Array(a)) if k == "firstBatch" || k == "nextBatch" => {
                        for d in a {
                            if let Some(d) = d?.as_document() {
                                self.docs.extend_from_slice(d.as_bytes());
                            }
                        }
                    }
                    (k, bson::RawBsonRef::Int64(n)) if k == "id" => self.id = n,
                    (k, bson::RawBsonRef::String(s)) if k == "ns" => self.ns = s.into(),
                    (k, bson::RawBsonRef::Document(d)) if k == "postBatchResumeToken" => self.token = Some(d.try_into()?),
                    _ => {}
                }
            }
            Ok(())
        })
    }
    /// Fetches more. False: there is no more.
    fn more(&mut self, wait: Option<Duration>) -> Result<bool> {
        if self.id == 0 {
            return Ok(false);
        }
        let (db, coll) = self.ns.split_once('.').unwrap_or((&self.ns, ""));
        let mut c = doc! { "getMore": self.id, "collection": coll };
        c.extend(self.marks.clone());
        if let Some(n) = &self.size {
            c.insert("batchSize", n.clone());
        }
        if let Some(w) = wait {
            c.insert("maxTimeMS", w.as_millis() as i64);
        }
        let db = db.to_string();
        let id = std::mem::take(&mut self.id); // after an error there is nothing left to close
        self.fetch(&db, c, None)?;
        debug_assert!(self.id == 0 || self.id == id);
        Ok(true)
    }
    /// The next document as it is stored.
    fn raw(&mut self) -> Result<Option<&RawDocument>> {
        while self.at == self.docs.len() {
            if !self.more(None)? {
                return Ok(None);
            }
        }
        self.here()
    }
    /// The next document of those that have been fetched.
    fn here(&mut self) -> Result<Option<&RawDocument>> {
        let rest = &self.docs[self.at..];
        let Some(n) = rest.first_chunk::<4>() else { return Ok(None) };
        let n = u32::from_le_bytes(*n) as usize;
        self.at += n;
        Ok(Some(RawDocument::from_bytes(&rest[..n])?))
    }
    /// The same results as values of another type.
    pub fn with_type<U>(self) -> Cursor<U> {
        let mut c = self;
        let id = std::mem::take(&mut c.id); // what is left of the old one has nothing to close
        Cursor { db: c.db.clone(), docs: std::mem::take(&mut c.docs), at: c.at, id, ns: std::mem::take(&mut c.ns), size: c.size.take(), marks: std::mem::take(&mut c.marks), token: c.token.take(), of: PhantomData }
    }
}
impl<T: DeserializeOwned> Iterator for Cursor<T> {
    type Item = Result<T>;
    fn next(&mut self) -> Option<Result<T>> {
        let d = self.raw().transpose()?;
        Some(d.and_then(|d| Ok(bson::deserialize_from_slice(d.as_bytes())?)))
    }
}
impl<T> Drop for Cursor<T> {
    fn drop(&mut self) {
        if self.id != 0 {
            let (db, coll) = self.ns.split_once('.').unwrap_or((&self.ns, ""));
            _ = self.db.client.run(db, doc! { "killCursors": coll, "cursors": [self.id] }, None, None, |_| Ok(()));
        }
    }
}

/// A number of a reply, whichever type it has.
fn number(d: &Document, k: &str) -> u64 {
    match d.get(k) {
        Some(Bson::Int32(n)) => *n as u64,
        Some(Bson::Int64(n)) => *n as u64,
        Some(Bson::Double(n)) => *n as u64,
        _ => 0,
    }
}
/// Adds a value as BSON to `o`, with a new `_id` if it has none. Returns the `_id`.
fn encode<T: Serialize>(value: &T, o: &mut Vec<u8>) -> Result<Bson> {
    let v = bson::serialize_to_vec(value)?;
    if let Some(id) = RawDocument::from_bytes(&v)?.get("_id")? {
        o.extend_from_slice(&v);
        return Ok(id.try_into()?);
    }
    let id = ObjectId::new();
    o.extend_from_slice(&(v.len() as u32 + 17).to_le_bytes());
    o.extend_from_slice(b"\x07_id\0");
    o.extend_from_slice(&id.bytes());
    o.extend_from_slice(&v[4..]);
    Ok(id.into())
}

/// Changes to listen to. See [`Collection::watch`].
#[must_use = "it does nothing before run()"]
pub struct Watch {
    on: Database,
    coll: Bson,
    stage: Document,
    pipeline: Vec<Document>,
    wait: Option<Duration>,
}
impl Watch {
    /// One of MongoDB's options for `$changeStream`, such as `fullDocument` or `resumeAfter`.
    pub fn option(mut self, name: &str, value: impl Into<Bson>) -> Self {
        self.stage.insert(name, value);
        self
    }
    /// How long [`ChangeStream::try_next`] waits; a second if this is not given.
    pub fn max_await_time(mut self, t: Duration) -> Self {
        self.wait = Some(t);
        self
    }
    pub fn run(self) -> Result<ChangeStream> {
        let mut pipeline = vec![doc! { "$changeStream": self.stage }];
        pipeline.extend(self.pipeline);
        let c = Cursor::open(&self.on, doc! { "aggregate": self.coll, "pipeline": pipeline, "cursor": {} }, None)?;
        Ok(ChangeStream { cursor: c, wait: self.wait, last: None })
    }
}
