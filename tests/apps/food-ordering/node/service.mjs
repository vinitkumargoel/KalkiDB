// The customer and cart service: the Node.js driver, Mongoose and MikroORM. usage: node service.mjs feature|types-write|types-read|storm|bench <uri> ...
import fs from "node:fs";
import { MongoClient, ObjectId, Decimal128, Long, Double, Int32, Binary, Timestamp, MinKey, MaxKey, BSONRegExp, Code, BSON } from "mongodb";
const LANG = "node";
const [what, uri, ...rest] = process.argv.slice(2);
const money = (c) => Decimal128.fromString(`${c < 0 ? "-" : ""}${Math.floor(Math.abs(c) / 100)}.${String(Math.abs(c) % 100).padStart(2, "0")}`);
export async function show(name, f) {
  let r;
  try { r = await f(); } catch (e) { r = { error: e.code ?? e.name, labels: [...(e.errorLabels ?? [])].sort() }; }
  console.log(`${name}: ${BSON.EJSON.stringify(r ?? null, { relaxed: false })}`);
}
const values = () => ({
  i32: new Int32(42), i64: Long.fromString("9007199254740993"), dbl: new Double(0.1), whole: new Double(42), negzero: new Double(-0), nan: new Double(NaN), inf: new Double(Infinity),
  dec: Decimal128.fromString("12.50"), decbig: Decimal128.fromString("9.999999999999999999999999999999999E+6144"), decnan: Decimal128.fromString("NaN"),
  date: new Date("2024-02-29T12:34:56.789Z"), olddate: new Date(-62135596800000), oid: new ObjectId("65a1b2c3d4e5f60718293a4b"),
  uuid: new Binary(Buffer.from("00112233445566778899aabbccddeeff", "hex"), 4), olduuid: new Binary(Buffer.from("7766554433221100ffeeddccbbaa9988", "hex"), 3), bin: new Binary(Buffer.from([0, 1, 2, 255]), 0),
  str: "Crème brûlée 🍮\0x", re: new BSONRegExp("^spicy", "i"), ts: new Timestamp({ t: 1700000000, i: 7 }), nil: null, yes: true,
  arr: [1, [2, "x"], { a: null }], obj: { b: 1, a: { z: 2 } }, min: new MinKey(), max: new MaxKey(), js: new Code("function() {}"),
});
const pause = (ms) => new Promise((r) => setTimeout(r, ms));

async function storm(client, seconds, workers, log) {
  const db = client.db("food"), end = Date.now() + seconds * 1000, out = fs.openSync(log, "a");
  const note = (...a) => fs.writeSync(out, a.join(" ") + "\n");
  const work = async (w) => {
    for (let n = 1; Date.now() < end; n++) {
      const k = `${LANG}-${w}-${n}`, cust = (w * 31 + n) % 200, rest = (w * 7 + n) % 20;
      const items = [[rest * 10 + n % 10, 1 + n % 3]], other = rest * 10 + (n * 3 + 1) % 10;
      if (other !== items[0][0]) items.push([other, 1]);
      const price = (i) => (i % 17 + 1) * 125, total = items.reduce((a, [i, q]) => a + price(i) * q, 0);
      try {
        const r = await client.withSession((session) => session.withTransaction(async () => {
          const no = (await db.collection("restaurants").findOneAndUpdate({ _id: rest }, { $inc: { seq: 1 } }, { session, returnDocument: "after" })).seq;
          for (const [i, q] of items) if (!(await db.collection("stock").updateOne({ _id: i, qty: { $gte: q } }, { $inc: { qty: -q } }, { session })).matchedCount) { await session.abortTransaction(); return "sold"; }
          await db.collection("orders").insertOne({ _id: k, restaurant: rest, number: no, customer: cust, status: "placed", lang: LANG, placedAt: new Date(), lines: items.map(([i, q]) => ({ item: i, qty: q, price: money(price(i)) })), total: money(total), history: [] }, { session });
          await db.collection("accounts").updateOne({ _id: `c${cust}` }, { $inc: { balance: money(-total) } }, { session });
          await db.collection("accounts").updateOne({ _id: `r${rest}` }, { $inc: { balance: money(total) } }, { session });
          return "ok";
        }));
        note(r, k);
        if (r === "ok") { await db.collection("orders").updateOne({ _id: k }, { $set: { status: "cooking" }, $push: { history: { s: "cooking", by: LANG } } }); note("cook", k); }
        const d = await db.collection("orders").findOneAndUpdate({ status: "cooking" }, { $set: { status: "delivered", courier: k } }, { sort: { placedAt: 1 }, projection: { _id: 1 } });
        if (d) note("dlv", d._id, k);
        if (n % 5 === 0) { await db.collection("pings").bulkWrite(Array.from({ length: 5 }, (_, i) => ({ insertOne: { document: { _id: `${k}-${i}`, of: k } } })), { ordered: false }); note("ping", k); }
      } catch (e) { note("err", k, e.code ?? e.name, String(e.message).slice(0, 150).replaceAll("\n", " ")); await pause(100); }
    }
  };
  await Promise.all(Array.from({ length: +workers }, (_, w) => work(w)));
}

async function bench(client, workers, scale) {
  const db = client.db("bench"), run = process.env.RUN ?? "0", base = Date.UTC(2026, 0, 1), [orders, counters, accounts, imports] = ["orders", "counters", "accounts", "imports"].map((x) => db.collection(x));
  const order = (k, i) => ({ _id: k, restaurant: i % 200, customer: i % 5000, status: "placed", placedAt: new Date(base + i * 1000), total: money(1000 + i % 5000), lines: [{ item: i % 977, qty: 1 + i % 3, price: money(995) }, { item: i % 499, qty: 1, price: money(450) }], note: "n".repeat(100), history: [] });
  const ops = [
    ["insert", 4000, (i, t) => orders.insertOne(order(`b-${LANG}-${run}-${t}-${i}`, i))],
    ["find by id", 8000, (i) => orders.findOne({ _id: `o${i * 7919 % 200000}` })],
    ["recent orders", 4000, (i) => orders.find({ customer: i * 31 % 5000 }).sort({ placedAt: -1 }).limit(20).toArray()],
    ["update", 4000, (i) => orders.updateOne({ _id: `o${i * 104729 % 200000}` }, { $set: { status: ["placed", "cooking", "sent", "done"][i % 4] }, $push: { history: { s: i % 4, at: new Date(base) } } })],
    ["find and modify", 4000, (i) => counters.findOneAndUpdate({ _id: i % 1000 }, { $inc: { n: 1 } }, { returnDocument: "after" })],
    ["transaction", 1500, (i, t) => client.withSession((session) => session.withTransaction(async () => {
      await counters.updateOne({ _id: i * 3 % 1000 }, { $inc: { n: 1 } }, { session });
      await orders.insertOne(order(`t-${LANG}-${run}-${t}-${i}`, i), { session });
      await accounts.updateOne({ _id: `c${i % 5000}` }, { $inc: { balance: money(100) } }, { session });
      await accounts.updateOne({ _id: `r${i % 1000}` }, { $inc: { balance: money(100) } }, { session });
    }))],
    ["bulk insert 500", 40, (i, t) => imports.insertMany(Array.from({ length: 500 }, (_, j) => order(`i-${LANG}-${run}-${t}-${i}-${j}`, j)), { ordered: false })],
    ["report", 160, (i) => orders.aggregate([{ $match: { restaurant: i % 200 } }, { $group: { _id: "$status", n: { $sum: 1 }, total: { $sum: "$total" } } }, { $sort: { _id: 1 } }]).toArray()],
  ];
  const par = async (total, f, tag) => {
    const lat = []; let next = 0; const t0 = performance.now();
    await Promise.all(Array.from({ length: +workers }, async () => { for (let i; (i = next++) < total;) { const t = performance.now(); await f(i, tag); lat.push(performance.now() - t); } }));
    return [(performance.now() - t0) / 1000, lat.sort((a, b) => a - b)];
  };
  for (const [op, m, f] of ops) {
    const n = Math.max(+workers, Math.floor(m * scale));
    await par(n, f, "w");
    const [secs, lat] = await par(n, f, "m");
    console.log(JSON.stringify({ op, n, secs, p50: lat[Math.floor(n / 2)], p99: lat[Math.min(n - 1, Math.floor(n * 99 / 100))] }));
  }
}

if (what === "feature") await (await import("./mappers.mjs")).default(uri, show);
else {
  const client = await MongoClient.connect(uri), types = client.db("food").collection("types");
  if (what === "types-write") { await types.deleteOne({ _id: LANG }); await types.insertOne({ _id: LANG, ...values() }); }
  if (what === "types-read") {
    for (const [f, v] of Object.entries(values())) await show(`find ${f}`, async () => (await types.find({ [f]: { $eq: v } }, { projection: { _id: 1 } }).sort({ _id: 1 }).toArray()).map((d) => d._id));
    await show("sum", () => types.aggregate([{ $sort: { _id: 1 } }, { $project: { n: { $add: ["$i32", "$i64"] }, d: { $add: ["$dec", "$dbl"] }, t: { $map: { input: { $objectToArray: "$$ROOT" }, in: { $type: "$$this.v" } } } } }], { promoteLongs: false }).toArray());
  }
  if (what === "watch") {
    const out = fs.openSync(rest[0], "a"), open = (at) => client.db("food").collection("orders").watch([], { maxAwaitTimeMS: 500, ...(at && { resumeAfter: at }) });
    let s = open(), at, over = false;
    await s.tryNext();
    fs.writeSync(out, "open\n");
    while (!over) try { for await (const e of s) { at = e._id; const f = e.updateDescription?.updatedFields ?? {}; fs.writeSync(out, `${e.operationType} ${e.documentKey._id} ${f.status ?? "-"} ${f.courier ?? "-"}\n`); if (e.documentKey._id === "stop") { over = true; break; } } } catch (e) { console.log("again after", e.message); await pause(300); s = open(at); }
    await s.close();
  }
  if (what === "storm") await storm(client, ...rest);
  if (what === "bench") await bench(client, ...rest);
  await client.close();
}
