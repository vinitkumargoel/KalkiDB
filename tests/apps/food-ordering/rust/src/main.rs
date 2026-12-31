// The stock service, with the Rust driver. usage: food feature|types-write|types-read|storm|bench <uri> ...
use futures::{FutureExt, StreamExt, TryStreamExt};
use mongodb::bson::{self, doc, oid::ObjectId, spec::BinarySubtype, Binary, Bson, DateTime, Decimal128, Document, Regex, Timestamp};
use mongodb::{error::{ErrorKind, Result, WriteFailure}, options::*, Client, ClientSession, Collection, IndexModel};
use serde::{Deserialize, Serialize};
use std::{io::Write, str::FromStr, sync::{atomic::{AtomicUsize, Ordering as AddOrder}, Arc, Mutex}, time::{Duration, Instant}};

const LANG: &str = "rust";

fn dec(s: &str) -> Decimal128 { Decimal128::from_str(s).unwrap() }
fn money(c: i64) -> Decimal128 { dec(&format!("{}{}.{:02}", if c < 0 { "-" } else { "" }, c.abs() / 100, c.abs() % 100)) }

fn code(e: &mongodb::error::Error) -> (Bson, Vec<String>) {
    let mut l: Vec<String> = e.labels().iter().map(|x| x.to_string()).collect();
    l.sort();
    let c = match &*e.kind {
        ErrorKind::Command(c) => c.code.into(),
        ErrorKind::Write(WriteFailure::WriteError(w)) => w.code.into(),
        ErrorKind::InsertMany(m) => m.write_errors.iter().flatten().map(|w| Bson::from(w.code)).collect::<Vec<_>>().into(),
        k => format!("{k:?}").split(['(', ' ', '{']).next().unwrap().to_string().into(),
    };
    (c, l)
}
fn show(name: &str, r: Result<impl Into<Bson>>) {
    let b: Bson = match r { Ok(v) => v.into(), Err(e) => { let (c, l) = code(&e); doc! {"error": c, "labels": l}.into() } };
    println!("{name}: {}", b.into_canonical_extjson());
}
async fn all(c: Result<mongodb::Cursor<Document>>) -> Result<Vec<Document>> { c?.try_collect().await }

fn values() -> Document {
    let bin = |s, h: &str| Binary { subtype: s, bytes: hex::decode(h).unwrap() };
    doc! {"i32": 42, "i64": 9007199254740993i64, "dbl": 0.1, "whole": 42.0, "negzero": -0.0, "nan": f64::NAN, "inf": f64::INFINITY,
        "dec": dec("12.50"), "decbig": dec("9.999999999999999999999999999999999E+6144"), "decnan": dec("NaN"),
        "date": DateTime::from_millis(1709210096789), "olddate": DateTime::from_millis(-62135596800000), "oid": ObjectId::parse_str("65a1b2c3d4e5f60718293a4b").unwrap(),
        "uuid": bin(BinarySubtype::Uuid, "00112233445566778899aabbccddeeff"), "olduuid": bin(BinarySubtype::UuidOld, "7766554433221100ffeeddccbbaa9988"), "bin": bin(BinarySubtype::Generic, "000102ff"),
        "str": "Crème brûlée 🍮\0x", "re": Bson::RegularExpression(Regex { pattern: "^spicy".try_into().unwrap(), options: "i".try_into().unwrap() }), "ts": Timestamp { time: 1700000000, increment: 7 }, "nil": Bson::Null, "yes": true,
        "arr": [1, [2, "x"], {"a": Bson::Null}], "obj": {"b": 1, "a": {"z": 2}}, "min": Bson::MinKey, "max": Bson::MaxKey, "js": Bson::JavaScriptCode("function() {}".into())}
}

#[derive(Serialize, Deserialize, Clone)]
struct Line { item: i32, qty: i32, price: Decimal128 }
#[derive(Serialize, Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
struct Order { #[serde(rename = "_id")] id: String, restaurant: i32, #[serde(skip_serializing_if = "Option::is_none")] number: Option<i32>, customer: i32, status: String, #[serde(skip_serializing_if = "Option::is_none")] lang: Option<String>,
    placed_at: DateTime, lines: Vec<Line>, total: Decimal128, #[serde(skip_serializing_if = "Option::is_none")] note: Option<String>, history: Vec<Document> }

#[derive(Clone)]
struct Job { k: String, cust: i32, rest: i32, items: Vec<(i32, i32)>, total: i64, db: mongodb::Database }
fn price(i: i32) -> i64 { ((i % 17 + 1) * 125) as i64 }

async fn place(s: &mut ClientSession, j: &Job) -> Result<&'static str> {
    let r = j.db.collection::<Document>("restaurants").find_one_and_update(doc! {"_id": j.rest}, doc! {"$inc": {"seq": 1}}).return_document(ReturnDocument::After).session(&mut *s).await?.unwrap();
    let no = r.get_i32("seq").unwrap();
    for (i, q) in &j.items {
        if j.db.collection::<Document>("stock").update_one(doc! {"_id": i, "qty": {"$gte": q}}, doc! {"$inc": {"qty": -q}}).session(&mut *s).await?.matched_count == 0 { s.abort_transaction().await?; return Ok("sold"); }
    }
    let lines = j.items.iter().map(|&(item, qty)| Line { item, qty, price: money(price(item)) }).collect();
    j.db.collection::<Order>("orders").insert_one(Order { id: j.k.clone(), restaurant: j.rest, number: Some(no), customer: j.cust, status: "placed".into(), lang: Some(LANG.into()), placed_at: DateTime::now(), lines, total: money(j.total), note: None, history: vec![] }).session(&mut *s).await?;
    let a = j.db.collection::<Document>("accounts");
    a.update_one(doc! {"_id": format!("c{}", j.cust)}, doc! {"$inc": {"balance": money(-j.total)}}).session(&mut *s).await?;
    a.update_one(doc! {"_id": format!("r{}", j.rest)}, doc! {"$inc": {"balance": money(j.total)}}).session(&mut *s).await?;
    Ok("ok")
}

async fn storm(client: Client, secs: u64, workers: i32, log: &str) {
    let out = Arc::new(Mutex::new(std::fs::OpenOptions::new().append(true).create(true).open(log).unwrap()));
    let (end, mut ts) = (Instant::now() + Duration::from_secs(secs), vec![]);
    for w in 0..workers {
        let (client, out) = (client.clone(), out.clone());
        ts.push(tokio::spawn(async move {
            let note = |s: String| writeln!(out.lock().unwrap(), "{s}").unwrap();
            let (db, mut n) = (client.database("food"), 0);
            while Instant::now() < end {
                n += 1;
                let (k, cust, rest) = (format!("{LANG}-{w}-{n}"), (w * 31 + n) % 200, (w * 7 + n) % 20);
                let mut items = vec![(rest * 10 + n % 10, 1 + n % 3)];
                let other = rest * 10 + (n * 3 + 1) % 10;
                if other != items[0].0 { items.push((other, 1)); }
                let total = items.iter().map(|&(i, q)| price(i) * q as i64).sum();
                let j = Job { k: k.clone(), cust, rest, items, total, db: db.clone() };
                let r: Result<()> = async {
                    let mut s = client.start_session().await?;
                    let r = s.start_transaction().and_run(j, |s, j| place(s, j).boxed()).await?;
                    note(format!("{r} {k}"));
                    let orders = db.collection::<Document>("orders");
                    if r == "ok" {
                        orders.update_one(doc! {"_id": &k}, doc! {"$set": {"status": "cooking"}, "$push": {"history": {"s": "cooking", "by": LANG}}}).await?;
                        note(format!("cook {k}"));
                    }
                    if let Some(d) = orders.find_one_and_update(doc! {"status": "cooking"}, doc! {"$set": {"status": "delivered", "courier": &k}}).sort(doc! {"placedAt": 1}).projection(doc! {"_id": 1}).await? { note(format!("dlv {} {k}", d.get_str("_id").unwrap())); }
                    if n % 5 == 0 {
                        db.collection("pings").insert_many((0..5).map(|i| doc! {"_id": format!("{k}-{i}"), "of": &k})).ordered(false).await?;
                        note(format!("ping {k}"));
                    }
                    Ok(())
                }.await;
                if let Err(e) = r { note(format!("err {k} {} {:.150}", code(&e).0, e.to_string().replace('\n', " "))); tokio::time::sleep(Duration::from_millis(100)).await; }
            }
        }));
    }
    for t in ts { t.await.unwrap(); }
}

fn mk(k: String, i: i64) -> Order {
    let line = |item, qty, p| Line { item: item as i32, qty, price: money(p) };
    Order { id: k, restaurant: (i % 200) as i32, number: None, customer: (i % 5000) as i32, status: "placed".into(), lang: None, placed_at: DateTime::from_millis(1767225600000 + i * 1000), lines: vec![line(i % 977, (1 + i % 3) as i32, 995), line(i % 499, 1, 450)], total: money(1000 + i % 5000), note: Some("n".repeat(100)), history: vec![] }
}
async fn op(c: &Client, name: &str, i: i64, t: &str, run: &str) -> Result<()> {
    let db = c.database("bench");
    let (o, cn): (Collection<Order>, Collection<Document>) = (db.collection("orders"), db.collection("counters"));
    match name {
        "insert" => { o.insert_one(mk(format!("b-{LANG}-{run}-{t}-{i}"), i)).await?; }
        "find by id" => { o.find_one(doc! {"_id": format!("o{}", i * 7919 % 200000)}).await?.unwrap(); }
        "recent orders" => { let _: Vec<Order> = o.find(doc! {"customer": i * 31 % 5000}).sort(doc! {"placedAt": -1}).limit(20).await?.try_collect().await?; }
        "update" => { o.update_one(doc! {"_id": format!("o{}", i * 104729 % 200000)}, doc! {"$set": {"status": (["placed", "cooking", "sent", "done"][i as usize % 4])}, "$push": {"history": {"s": (i % 4) as i32, "at": DateTime::from_millis(1767225600000)}}}).await?; }
        "find and modify" => { cn.find_one_and_update(doc! {"_id": (i % 1000) as i32}, doc! {"$inc": {"n": 1}}).return_document(ReturnDocument::After).await?; }
        "transaction" => {
            let mut s = c.start_session().await?;
            s.start_transaction().and_run((db, i, format!("t-{LANG}-{run}-{t}-{i}")), |s, (db, i, k)| async move {
                let (i, a) = (*i, db.collection::<Document>("accounts"));
                db.collection::<Document>("counters").update_one(doc! {"_id": (i * 3 % 1000) as i32}, doc! {"$inc": {"n": 1}}).session(&mut *s).await?;
                db.collection::<Order>("orders").insert_one(mk(k.clone(), i)).session(&mut *s).await?;
                a.update_one(doc! {"_id": format!("c{}", i % 5000)}, doc! {"$inc": {"balance": money(100)}}).session(&mut *s).await?;
                a.update_one(doc! {"_id": format!("r{}", i % 1000)}, doc! {"$inc": {"balance": money(100)}}).session(&mut *s).await?;
                Ok(())
            }.boxed()).await?;
        }
        "bulk insert 500" => { db.collection::<Order>("imports").insert_many((0..500).map(|j| mk(format!("i-{LANG}-{run}-{t}-{i}-{j}"), j))).ordered(false).await?; }
        _ => { let _: Vec<Document> = o.aggregate([doc! {"$match": {"restaurant": (i % 200) as i32}}, doc! {"$group": {"_id": "$status", "n": {"$sum": 1}, "total": {"$sum": "$total"}}}, doc! {"$sort": {"_id": 1}}]).await?.try_collect().await?; }
    }
    Ok(())
}
async fn par(c: &Client, workers: usize, total: usize, name: &'static str, tag: &'static str) -> (f64, Vec<f64>) {
    let (next, t0, mut ts) = (Arc::new(AtomicUsize::new(0)), Instant::now(), vec![]);
    for _ in 0..workers {
        let (c, next) = (c.clone(), next.clone());
        ts.push(tokio::spawn(async move {
            let (mut lat, run) = (vec![], std::env::var("RUN").unwrap_or("0".into()));
            loop {
                let i = next.fetch_add(1, AddOrder::SeqCst);
                if i >= total { return lat; }
                let t = Instant::now();
                op(&c, name, i as i64, tag, &run).await.unwrap();
                lat.push(t.elapsed().as_secs_f64() * 1000.0);
            }
        }));
    }
    let mut lat = vec![];
    for t in ts { lat.extend(t.await.unwrap()); }
    let s = t0.elapsed().as_secs_f64();
    lat.sort_by(f64::total_cmp);
    (s, lat)
}

async fn feature(client: Client, uri: &str) -> Result<()> {
    let db = client.database("food_rust");
    db.drop().await?;
    let c = db.collection::<Document>("stock");
    show("insert many, a duplicate", c.insert_many((0..500).map(|i| doc! {"_id": if i == 400 { 3 } else { i }, "sku": format!("SKU-{:04}", i * 7 % 500), "qty": i % 23, "cost": money(100 + i as i64), "lots": [{"n": i, "left": i % 7}, {"n": i + 1, "left": 3}]})).ordered(false).await.map(|r| r.inserted_ids.len() as i64));
    show("indexes", c.create_indexes([IndexModel::builder().keys(doc! {"sku": 1}).options(IndexOptions::builder().unique(true).build()).build(), IndexModel::builder().keys(doc! {"lots.n": 1, "qty": -1}).build(), IndexModel::builder().keys(doc! {"sku": "hashed"}).build()]).await.map(|r| r.index_names));
    show("duplicate sku", c.insert_one(doc! {"_id": 9999, "sku": "SKU-0007"}).await.map(|r| r.inserted_id));
    show("take from a lot", c.find_one_and_update(doc! {"_id": 12, "lots": {"$elemMatch": {"left": {"$gte": 2}}}}, doc! {"$inc": {"lots.$.left": -2, "qty": -2}, "$push": {"moves": {"$each": [{"n": 2, "at": DateTime::from_millis(5)}], "$slice": -5, "$position": 0}}}).return_document(ReturnDocument::After).await.map(|d| d.map(Bson::from).unwrap_or(Bson::Null)));
    show("bulk", client.bulk_write((0..6).map(|i| WriteModel::UpdateOne(UpdateOneModel::builder().namespace(c.namespace()).filter(doc! {"_id": 1000 + i / 2}).update(doc! {"$inc": {"qty": i}, "$setOnInsert": {"sku": format!("NEW-{}", i / 2)}}).upsert(true).build()))).verbose_results().await.map(|r| format!("{} {} {} {:?}", r.summary.upserted_count, r.summary.matched_count, r.summary.modified_count, { let mut v: Vec<_> = r.update_results.into_iter().collect(); v.sort_by_key(|x| x.0); v })));
    show("value of stock", all(c.aggregate([doc! {"$group": {"_id": {"$mod": ["$_id", 5]}, "value": {"$sum": {"$multiply": ["$qty", "$cost"]}}, "mean": {"$avg": "$cost"}, "dev": {"$stdDevSamp": "$qty"}, "first": {"$minN": {"input": "$sku", "n": 2}}}}, doc! {"$sort": {"_id": 1}}]).await).await);
    show("lots by raw", async { let mut n = 0; let mut b = 0; let mut cur = c.clone_with_type::<bson::RawDocumentBuf>().find(doc! {}).sort(doc! {"lots.n": -1, "_id": 1}).batch_size(33).await?; while cur.advance().await? { n += 1; b = b * 31 % 1000003 + cur.current().as_bytes().len(); } Ok(vec![n, b as i64]) }.await);
    show("write conflict is retried", async {
        let mut s = client.start_session().await?;
        let tries = Arc::new(AtomicUsize::new(0));
        s.start_transaction().read_concern(ReadConcern::snapshot()).write_concern(WriteConcern::majority()).max_commit_time(Duration::from_secs(5)).and_run((c.clone(), tries.clone()), |s, (c, tries)| async move {
            c.find_one(doc! {"_id": 20}).session(&mut *s).await?;
            if tries.fetch_add(1, AddOrder::SeqCst) < 2 { c.update_one(doc! {"_id": 20}, doc! {"$inc": {"qty": 1}}).await?; }
            c.update_one(doc! {"_id": 20}, doc! {"$inc": {"qty": 100}}).session(&mut *s).await?; Ok(())
        }.boxed()).await?;
        Ok(vec![tries.load(AddOrder::SeqCst) as i64, c.find_one(doc! {"_id": 20}).await?.unwrap().get_i32("qty").unwrap() as i64])
    }.await);
    show("cursor in a transaction", async {
        let mut s = client.start_session().causal_consistency(true).await?;
        s.start_transaction().await?;
        c.delete_many(doc! {"_id": {"$gte": 450, "$lt": 470}}).session(&mut s).await?;
        let mut cur = c.find(doc! {"_id": {"$gte": 440}}).sort(doc! {"_id": 1}).batch_size(5).session(&mut s).await?;
        let mut ids = vec![];
        while let Some(d) = cur.next(&mut s).await { ids.push(d?.get_i32("_id").unwrap()); }
        s.abort_transaction().await?;
        Ok(vec![ids.len() as i64, ids.iter().map(|x| *x as i64).sum(), c.count_documents(doc! {}).await? as i64])
    }.await);
    show("create in a transaction", async { let mut s = client.start_session().await?; s.start_transaction().await?; let n = db.collection::<Document>("born"); n.create_index(IndexModel::builder().keys(doc! {"a": 1}).build()).session(&mut s).await?; n.insert_one(doc! {"_id": 1}).session(&mut s).await?; s.commit_transaction().await?; s.commit_transaction().await?; let mut x = db.list_collection_names().await?; x.sort(); Ok(x) }.await);
    show("change stream, resumed", async {
        db.create_collection("moves").change_stream_pre_and_post_images(ChangeStreamPreAndPostImages::builder().enabled(true).build()).await?;
        let m = db.collection::<Document>("moves");
        let mut s = m.watch().full_document(FullDocumentType::Required).full_document_before_change(FullDocumentBeforeChangeType::WhenAvailable).await?;
        m.insert_one(doc! {"_id": 1, "a": [1, 2, 3], "big": "x".repeat(5000)}).await?;
        m.update_one(doc! {"_id": 1}, vec![doc! {"$set": {"a": {"$concatArrays": ["$a", [4]]}, "n.m": 1}}]).await?;
        m.update_one(doc! {"_id": 1}, doc! {"$pop": {"a": -1}, "$rename": {"n": "k"}, "$bit": {"z": {"or": 5}}}).await?;
        let e = s.next().await.unwrap()?;
        let mut t = m.watch().resume_after(e.id).full_document(FullDocumentType::WhenAvailable).full_document_before_change(FullDocumentBeforeChangeType::Required).await?;
        let mut out: Vec<Bson> = vec![];
        for _ in 0..2 { let e = t.next().await.unwrap()?; let u = e.update_description.unwrap(); let len = |d: Option<Document>| d.map(|d| d.get_array("a").unwrap().len() as i32);
            out.push(doc! {"set": u.updated_fields, "gone": u.removed_fields, "cut": u.truncated_arrays.map(|a| a.len() as i32), "after": len(e.full_document), "before": len(e.full_document_before_change)}.into()); }
        Ok(out)
    }.await);
    for z in ["snappy", "zlib", "zstd"] { show(&format!("compression {z}"), async { let k = Client::with_uri_str(format!("{uri}&compressors={z}&maxPoolSize=2&minPoolSize=2")).await?; let o = k.database("food_rust").collection::<Document>("stock"); let r = futures::future::try_join_all((0..30).map(|i| { let o = o.clone(); async move { o.count_documents(doc! {"qty": i % 23}).await } })).await?; Ok(r.iter().sum::<u64>() as i64) }.await); }
    show("GridFS", async { use futures::{AsyncReadExt, AsyncWriteExt}; let b = db.gridfs_bucket(GridFsBucketOptions::builder().chunk_size_bytes(777u32).build()); let mut u = b.open_upload_stream("menu.pdf").await?; let id = u.id().clone(); u.write_all(&vec![7; 10_000]).await?; u.close().await?; let mut v = vec![]; b.open_download_stream(id).await?.read_to_end(&mut v).await?; Ok(v.len() as i64) }.await);
    show("distinct", c.distinct("lots.left", doc! {"qty": {"$gt": 20}}).await);
    show("run command cursor", async { db.run_cursor_command(doc! {"find": "stock", "filter": {"qty": 5}, "sort": {"_id": 1}, "projection": {"cost": 1}, "batchSize": 2}).await?.try_collect::<Vec<Document>>().await }.await);
    Ok(())
}

#[tokio::main]
async fn main() -> Result<()> {
    let a: Vec<String> = std::env::args().collect();
    let client = Client::with_uri_str(&a[2]).await?;
    let types = client.database("food").collection::<Document>("types");
    match a[1].as_str() {
        "types-write" => { types.delete_one(doc! {"_id": LANG}).await?; let mut d = doc! {"_id": LANG}; d.extend(values()); types.insert_one(d).await?; }
        "types-read" => {
            for (f, v) in values() { show(&format!("find {f}"), all(types.find(doc! {f: {"$eq": v}}).sort(doc! {"_id": 1}).projection(doc! {"_id": 1}).await).await); }
            show("sum", all(types.aggregate([doc! {"$sort": {"_id": 1}}, doc! {"$project": {"n": {"$add": ["$i32", "$i64"]}, "d": {"$add": ["$dec", "$dbl"]}, "t": {"$map": {"input": {"$objectToArray": "$$ROOT"}, "in": {"$type": "$$this.v"}}}}}]).await).await);
        }
        "storm" => storm(client, a[3].parse().unwrap(), a[4].parse().unwrap(), &a[5]).await,
        "bench" => {
            let (w, scale): (usize, f64) = (a[3].parse().unwrap(), a[4].parse().unwrap());
            for (name, n) in [("insert", 4000), ("find by id", 8000), ("recent orders", 4000), ("update", 4000), ("find and modify", 4000), ("transaction", 1500), ("bulk insert 500", 40), ("report", 160)] {
                let n = w.max((n as f64 * scale) as usize);
                par(&client, w, w.max(n / 10), name, "w").await;
                let (secs, lat) = par(&client, w, n, name, "m").await;
                println!("{}", serde_json::json!({"op": name, "n": n, "secs": secs, "p50": lat[n / 2], "p99": lat[(n - 1).min(n * 99 / 100)]}));
            }
        }
        _ => feature(client, &a[2]).await?,
    }
    Ok(())
}
