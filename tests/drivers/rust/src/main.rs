//! The checks with MongoDB's Rust driver. usage: drivers <uri>
use futures::{StreamExt, TryStreamExt};
use mongodb::bson::{doc, Document};
use mongodb::error::{Error, ErrorKind, Result, WriteFailure};
use mongodb::options::ReturnDocument;
use mongodb::{Client, IndexModel};
use std::{fmt::Debug, future::Future, time::Duration};

async fn check<T: Debug>(name: &str, f: impl Future<Output = Result<T>>) {
    match f.await {
        Ok(r) => println!("{name}: {r:?}"),
        Err(e) => println!("{name}: error {:?} {:?}", code(&e), e.labels()),
    }
}
fn code(e: &Error) -> Option<i32> {
    match &*e.kind {
        ErrorKind::Command(c) => Some(c.code),
        ErrorKind::Write(WriteFailure::WriteError(w)) => Some(w.code),
        _ => None,
    }
}

#[tokio::main]
async fn main() -> Result<()> {
    let uri = std::env::args().nth(1).expect("a connection string");
    let client = Client::with_uri_str(&uri).await?;
    let db = client.database("drv_rust");
    db.drop().await?;
    let c = db.collection::<Document>("c");
    check("insert", async { Ok(c.insert_many((0..500).map(|i| doc! {"_id": i, "a": i % 10})).await?.inserted_ids.len()) }).await;
    check("cursor", async {
        let mut cur = c.find(doc! {"a": {"$gt": 5}}).batch_size(11).sort(doc! {"_id": -1}).await?;
        let mut n = 0;
        while let Some(d) = cur.try_next().await? {
            n += d.get_i32("_id").unwrap_or(0);
        }
        Ok(n)
    })
    .await;
    check("update", async { c.update_many(doc! {"a": 1}, doc! {"$inc": {"n": 1}}).await.map(|r| (r.matched_count, r.modified_count)) }).await;
    check("duplicate", async { c.insert_one(doc! {"_id": 1}).await }).await;
    check("find and modify", async { c.find_one_and_update(doc! {"_id": 3}, doc! {"$set": {"z": 1}}).return_document(ReturnDocument::After).await }).await;
    check("aggregate", async { c.aggregate([doc! {"$group": {"_id": "$a", "n": {"$sum": 1}}}, doc! {"$sort": {"_id": 1}}]).await?.try_collect::<Vec<_>>().await }).await;
    check("indexes", async {
        c.create_index(IndexModel::builder().keys(doc! {"a": 1}).build()).await?;
        c.list_index_names().await
    })
    .await;
    let bank = db.collection::<Document>("bank");
    check("transaction", async {
        bank.insert_many([doc! {"_id": "a", "n": 100}, doc! {"_id": "b", "n": 0}]).await?;
        let mut s = client.start_session().await?;
        s.start_transaction().await?;
        bank.update_one(doc! {"_id": "a"}, doc! {"$inc": {"n": -10}}).session(&mut s).await?;
        bank.update_one(doc! {"_id": "b"}, doc! {"$inc": {"n": 10}}).session(&mut s).await?;
        s.commit_transaction().await?;
        s.start_transaction().await?;
        bank.insert_one(doc! {"_id": "c"}).session(&mut s).await?;
        s.abort_transaction().await?;
        bank.find(doc! {}).sort(doc! {"_id": 1}).await?.try_collect::<Vec<_>>().await
    })
    .await;
    check("transactions that conflict", async {
        let all = (0..12).map(|_| {
            let (client, bank) = (client.clone(), bank.clone());
            tokio::spawn(async move {
                let mut s = client.start_session().await?;
                loop {
                    s.start_transaction().await?;
                    let one = async {
                        let d = bank.find_one(doc! {"_id": "a"}).session(&mut s).await?.unwrap_or_default();
                        bank.update_one(doc! {"_id": "a"}, doc! {"$set": {"n": d.get_i32("n").unwrap_or(0) + 1}}).session(&mut s).await?;
                        s.commit_transaction().await
                    };
                    match one.await {
                        Err(e) if e.contains_label("TransientTransactionError") => {
                            s.abort_transaction().await.ok();
                            tokio::time::sleep(Duration::from_millis(5)).await;
                        }
                        r => return r,
                    }
                }
            })
        });
        for r in futures::future::join_all(all).await {
            r.expect("a task")?;
        }
        bank.find_one(doc! {"_id": "a"}).await
    })
    .await;
    check("change stream", async {
        let w = db.collection::<Document>("w");
        w.insert_one(doc! {"_id": 0}).await?;
        let mut s = w.watch().await?;
        w.insert_many([doc! {"_id": 1}, doc! {"_id": 2}, doc! {"_id": 3}]).await?;
        let first = s.next().await.transpose()?;
        let mut out = vec![first.and_then(|e| e.document_key)];
        let token = s.resume_token();
        drop(s);
        let mut s = w.watch().resume_after(token).await?;
        for _ in 0..2 {
            out.push(s.next().await.transpose()?.and_then(|e| e.document_key));
        }
        Ok(out)
    })
    .await;
    check("compression", async { Client::with_uri_str(format!("{uri}&compressors=zlib")).await?.database("drv_rust").collection::<Document>("c").count_documents(doc! {"a": 5}).await }).await;
    Ok(())
}
