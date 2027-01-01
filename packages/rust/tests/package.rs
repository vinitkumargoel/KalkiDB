//! Checks the package, not the database: that arguments arrive, and what becomes of results and errors.
use kalkidb_embedded::bson::{Bson, Document, doc};
use kalkidb_embedded::{Client, Error, Options};
use serde::{Deserialize, Serialize};
use std::time::{Duration, Instant};

#[derive(Serialize, Deserialize, PartialEq, Debug, Clone)]
struct Bird {
    _id: i32,
    name: String,
    legs: i32,
}
fn bird(i: i32) -> Bird {
    Bird { _id: i, name: format!("bird {i}"), legs: 2 }
}
struct Dir(std::path::PathBuf);
impl Dir {
    fn new(name: &str) -> Dir {
        Dir(std::env::temp_dir().join(format!("kalkidb-rust-{}-{name}", std::process::id())))
    }
    fn open(&self) -> Client {
        Client::open_with(&self.0, Options { transactions: true, ..Default::default() }).unwrap()
    }
}
impl Drop for Dir {
    fn drop(&mut self) {
        _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn values_come_back() {
    let dir = Dir::new("values");
    let client = dir.open();
    let birds = client.database("shore").collection::<Bird>("birds");
    assert_eq!(birds.insert_one(&bird(1)).unwrap(), Bson::Int32(1));
    assert_eq!(birds.insert_many(&(2..=1000).map(bird).collect::<Vec<_>>()).unwrap().len(), 999);
    assert_eq!(birds.find_one(doc! { "_id": 7 }).unwrap(), Some(bird(7)));
    assert_eq!(birds.find_one(doc! { "_id": 0 }).unwrap(), None);
    let some: Vec<Bird> = birds.find(doc! { "_id": { "$gt": 5 } }).sort(doc! { "_id": -1 }).skip(1).limit(2).run().unwrap().map(|b| b.unwrap()).collect();
    assert_eq!(some, [bird(999), bird(998)]);
    assert_eq!(birds.find(doc! {}).option("batchSize", 7).run().unwrap().count(), 1000);
    assert_eq!((birds.count_documents(doc! { "_id": { "$lt": 11 } }).unwrap(), birds.estimated_document_count().unwrap()), (10, 1000));
    let u = birds.update_one(doc! { "_id": 1 }, doc! { "$inc": { "legs": 1 } }).unwrap();
    assert_eq!((u.matched, u.modified, u.upserted_id), (1, 1, None));
    assert_eq!(birds.update_many(doc! {}, vec![doc! { "$set": { "legs": { "$add": ["$legs", 1] } } }]).unwrap().modified, 1000);
    assert_eq!(birds.find_one_and_update(doc! { "_id": 1 }, doc! { "$set": { "legs": 0 } }, doc! { "new": true }).unwrap().unwrap().legs, 0);
    assert_eq!(birds.replace_with(doc! { "_id": -1 }, &bird(-1), doc! { "upsert": true }, None).unwrap().upserted_id, Some(Bson::Int32(-1)));
    assert_eq!((birds.delete_one(doc! { "_id": -1 }).unwrap(), birds.delete_many(doc! { "_id": { "$gt": 990 } }).unwrap()), (1, 10));
    let mut all = birds.aggregate([doc! { "$group": { "_id": "$legs", "n": { "$sum": 1 } } }, doc! { "$sort": { "_id": 1 } }]).unwrap();
    assert_eq!(all.next().unwrap().unwrap(), doc! { "_id": 0, "n": 1 });
    #[derive(Deserialize)]
    struct N {
        n: i32,
    }
    assert_eq!(all.with_type::<N>().next().unwrap().unwrap().n, 989);
    let id = client.database("shore").collection("others").insert_one(&doc! { "a": 1 }).unwrap();
    assert!(id.as_object_id().is_some());
    assert_eq!(client.database("shore").collection::<Document>("others").find_one(doc! { "_id": id.clone() }).unwrap(), Some(doc! { "_id": id, "a": 1 }));
}
#[test]
fn errors_say_what_happened() {
    let dir = Dir::new("errors");
    let client = dir.open();
    let birds = client.database("shore").collection::<Bird>("birds");
    birds.insert_one(&bird(3)).unwrap();
    assert!(birds.insert_one(&bird(3)).unwrap_err().is_duplicate_key());
    match birds.insert_many(&[bird(1), bird(2), bird(3), bird(4)]) {
        Err(Error::Write { errors, done }) => assert_eq!((errors[0].index, errors[0].code, done), (2, 11000, 2)),
        r => panic!("{r:?}"),
    }
    assert!(matches!(birds.update_one(doc! {}, doc! { "legs": 1 }), Err(Error::Usage(_))));
    let plain = client.database("shore").collection::<Document>("birds");
    assert!(matches!(plain.replace_one(doc! { "_id": 3 }, &doc! { "$set": { "legs": 7 } }), Err(Error::Usage(_))));
    assert_eq!(birds.find_one(doc! { "_id": 3 }).unwrap(), Some(bird(3)));
    assert_eq!(birds.aggregate([doc! { "$nothing": 1 }]).err().unwrap().code(), Some(40324));
    assert!(matches!(birds.find(doc! {}).projection(doc! { "name": 1 }).first(), Err(Error::Bson(_))));
    let other = Client::open(&dir.0).unwrap();
    client.close();
    assert!(matches!(birds.find_one(doc! {}), Err(Error::Closed(_))));
    assert_eq!(other.database("shore").collection::<Bird>("birds").count_documents(doc! {}).unwrap(), 3);
}
#[test]
fn collections_and_indexes() {
    let dir = Dir::new("collections");
    let client = dir.open();
    let db = client.database("shore");
    let c = db.collection::<Document>("a");
    assert_eq!(c.create_index(doc! { "x": 1, "y": -1 }, doc! { "unique": true }).unwrap(), "x_1_y_-1");
    assert_eq!(c.list_indexes().unwrap().count(), 2);
    c.drop_index("x_1_y_-1").unwrap();
    db.create_collection("log", doc! { "capped": true, "size": 4096 }).unwrap();
    c.rename("b").unwrap();
    let mut names = db.list_collection_names().unwrap();
    names.sort();
    assert_eq!(names, ["b", "log"]);
    assert!(client.list_database_names().unwrap().contains(&"shore".to_string()));
    db.drop().unwrap();
    assert!(db.list_collection_names().unwrap().is_empty());
    client.flush().unwrap();
}
#[test]
fn transactions() {
    let dir = Dir::new("transactions");
    let client = dir.open();
    let c = client.database("bank").collection::<Document>("accounts");
    c.insert_one(&doc! { "_id": 1, "n": 0 }).unwrap();
    let r: Result<(), _> = client.start_session().with_transaction(|s| {
        c.update_with(doc! { "_id": 1 }, doc! { "$inc": { "n": 1 } }, false, doc! {}, Some(s))?;
        assert_eq!(c.find(doc! {}).session(s).first()?.unwrap().get_i32("n").unwrap(), 1);
        assert_eq!(c.find_one(doc! {})?.unwrap().get_i32("n").unwrap(), 0);
        Err(Error::Usage("no".into()))
    });
    assert!(matches!(r, Err(Error::Usage(_))));
    std::thread::scope(|t| {
        for _ in 0..4 {
            t.spawn(|| {
                let mut s = client.start_session();
                for _ in 0..50 {
                    s.with_transaction(|s| {
                        let n = c.find(doc! {}).session(s).first()?.unwrap().get_i32("n").unwrap();
                        c.update_with(doc! { "_id": 1 }, doc! { "$set": { "n": n + 1 } }, false, doc! {}, Some(s))
                    })
                    .unwrap();
                }
            });
        }
    });
    assert_eq!(c.find_one(doc! {}).unwrap().unwrap().get_i32("n").unwrap(), 200);
    // the next sessions go on with the names of those that have ended
    for i in 0..20 {
        client.start_session().with_transaction(|s| c.update_with(doc! { "_id": 1 }, doc! { "$set": { "n": i } }, false, doc! {}, Some(s))).unwrap();
    }
    let r = client.database("admin").run_command(doc! { "serverStatus": 1 }).unwrap();
    assert!(r.get_document("logicalSessionRecordCache").unwrap().get_i32("sessionCatalogSize").unwrap() <= 5, "{r}");
}
#[test]
fn changes() {
    let dir = Dir::new("changes");
    let client = dir.open();
    let c = client.database("shore").collection::<Document>("birds");
    let mut w = c.watch([]).max_await_time(Duration::from_millis(50)).run().unwrap();
    assert_eq!(w.try_next().unwrap(), None);
    c.insert_one(&doc! { "_id": 1 }).unwrap();
    assert_eq!(w.next().unwrap().unwrap().get_document("fullDocument").unwrap(), &doc! { "_id": 1 });
    let token = w.resume_token().unwrap();
    c.delete_one(doc! { "_id": 1 }).unwrap();
    let mut again = client.watch([]).option("resumeAfter", token).run().unwrap();
    assert_eq!(again.next().unwrap().unwrap().get_str("operationType").unwrap(), "delete");
    // closing ends the wait
    let begin = Instant::now();
    let t = std::thread::spawn(move || c.watch([]).max_await_time(Duration::from_secs(60)).run().unwrap().next());
    std::thread::sleep(Duration::from_millis(100));
    client.close();
    assert!(t.join().unwrap().unwrap().is_err());
    assert!(begin.elapsed() < Duration::from_secs(2));
}
thread_local!(static KEPT: std::cell::RefCell<Vec<Box<dyn std::any::Any>>> = const { std::cell::RefCell::new(vec![]) });
#[test]
fn dropped_as_the_thread_ends() {
    let dir = Dir::new("ending");
    let client = dir.open();
    let c = client.database("shore").collection::<Document>("birds");
    c.insert_many(&(0..500).map(|i| doc! { "_id": i }).collect::<Vec<_>>()).unwrap();
    let there = c.clone();
    std::thread::spawn(move || {
        KEPT.with_borrow_mut(|k| k.clear()); // before the first command, so it goes after what the package keeps for the thread
        let cursor = there.find(doc! {}).run().unwrap();
        KEPT.with_borrow_mut(|k| k.push(Box::new(cursor)));
    })
    .join()
    .unwrap();
    let r = client.database("admin").run_command(doc! { "serverStatus": 1 }).unwrap();
    let open = r.get_document("metrics").unwrap().get_document("cursor").unwrap().get_document("open").unwrap();
    assert!(!matches!(open.get("total"), Some(Bson::Int64(1) | Bson::Int32(1))), "{open}");
}
