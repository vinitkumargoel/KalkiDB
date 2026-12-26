//! The same as bench.py for Rust, with rusqlite. usage: cargo run --release [rounds]
use rusqlite::{Connection, params};
use sandpiperdb_embedded::{Client, bson::doc};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::hint::black_box;
use std::path::Path;
use std::time::Instant;
const N: i64 = 50_000;
#[derive(Serialize, Deserialize)]
struct Doc {
    _id: i64,
    username: String,
    email: String,
    age: i64,
    group: i64,
    balance: f64,
    created: i64,
    active: bool,
    city: String,
    bio: String,
}
fn make(i: i64) -> Doc {
    Doc { _id: i, username: format!("user{i:012}"), email: format!("user{i}@example.com"), age: i % 60, group: i * 7919 % 1000, balance: i as f64 / 7.0, created: 1700000000000 + i, active: true, city: "Bengaluru".into(), bio: "x".repeat(80) }
}
type Results = BTreeMap<&'static str, BTreeMap<&'static str, Vec<f64>>>;
fn time(all: &mut Results, work: &'static str, name: &'static str, mut f: impl FnMut(i64)) {
    let (start, mut n) = (Instant::now(), 0);
    while start.elapsed().as_secs_f64() < 1.0 {
        (n..n + 100).for_each(&mut f);
        n += 100;
    }
    all.entry(work).or_default().entry(name).or_default().push(n as f64 / start.elapsed().as_secs_f64());
}
fn sandpiper(dir: &Path, all: &mut Results) {
    const NAME: &str = "SandpiperDB";
    let c = Client::open(dir).unwrap();
    let t = c.database("bench").collection::<Doc>("docs");
    t.insert_many(&(0..N).map(make).collect::<Vec<_>>()).unwrap();
    t.create_index(doc! { "group": 1, "created": -1 }, doc! {}).unwrap();
    time(all, "Insert", NAME, |i| _ = t.insert_one(&make(N + i)).unwrap());
    time(all, "Read by id", NAME, |i| _ = black_box(t.find_one(doc! { "_id": i * 7919 % N }).unwrap().unwrap()));
    time(all, "Update", NAME, |i| _ = t.update_one(doc! { "_id": i * 7919 % N }, doc! { "$inc": { "age": 1 } }).unwrap());
    time(all, "Indexed query, 20 results", NAME, |i| assert_eq!(t.find(doc! { "group": i % 1000 }).sort(doc! { "created": -1 }).limit(20).run().unwrap().map(|d| black_box(d.unwrap())).count(), 20));
}
fn row(r: &rusqlite::Row) -> rusqlite::Result<Doc> {
    Ok(Doc { _id: r.get(0)?, username: r.get(1)?, email: r.get(2)?, age: r.get(3)?, group: r.get(4)?, balance: r.get(5)?, created: r.get(6)?, active: r.get(7)?, city: r.get(8)?, bio: r.get(9)? })
}
fn sqlite(file: &Path, all: &mut Results) {
    const NAME: &str = "SQLite";
    let c = Connection::open(file).unwrap();
    c.execute_batch("pragma journal_mode = wal; pragma synchronous = normal; pragma mmap_size = 2147418112; create table docs (id integer primary key, username text, email text, age integer, grp integer, balance real, created integer, active integer, city text, bio text); begin").unwrap();
    let mut s = c.prepare("insert into docs values (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)").unwrap();
    let mut insert = |d: Doc| _ = s.execute(params![d._id, d.username, d.email, d.age, d.group, d.balance, d.created, d.active, d.city, d.bio]).unwrap();
    (0..N).map(make).for_each(&mut insert);
    c.execute_batch("commit; create index i on docs (grp, created desc)").unwrap();
    time(all, "Insert", NAME, |i| insert(make(N + i)));
    let mut s = c.prepare("select * from docs where id = ?").unwrap();
    time(all, "Read by id", NAME, |i| _ = black_box(s.query_row([i * 7919 % N], row).unwrap()));
    let mut s = c.prepare("update docs set age = age + 1 where id = ?").unwrap();
    time(all, "Update", NAME, |i| assert_eq!(s.execute([i * 7919 % N]).unwrap(), 1));
    let mut s = c.prepare("select * from docs where grp = ? order by created desc limit 20").unwrap();
    time(all, "Indexed query, 20 results", NAME, |i| assert_eq!(s.query_map([i % 1000], row).unwrap().map(|d| black_box(d.unwrap())).count(), 20));
}
fn main() {
    let (rounds, mut all) = (std::env::args().nth(1).map_or(3, |n| n.parse().unwrap()), Results::new());
    for n in 0..rounds {
        let dir = std::env::temp_dir().join(format!("bench-{}-{n}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        sqlite(&dir.join("db"), &mut all);
        sandpiper(&dir.join("data"), &mut all);
        std::fs::remove_dir_all(&dir).unwrap();
    }
    for (work, r) in &mut all {
        print!("{work:26}");
        for (name, v) in r {
            v.sort_by(f64::total_cmp);
            print!(" {name} {:>9.0}  ", v[v.len() / 2]);
        }
        println!();
    }
}
