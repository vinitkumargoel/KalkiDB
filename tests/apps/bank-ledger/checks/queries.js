// Random questions about a large ledger, with amounts of every form a decimal can have, asked several times while payments change it.
import { Decimal128, Long, Int32, Double } from "mongodb";
import { random } from "../src/random.js";
import { attempt, Differences } from "../src/compare.js";
const D = (s) => Decimal128.fromString(String(s)), DAY = 86400e3, T0 = Date.UTC(2026, 0, 1);

function entry(r, i, odd) {
  const account = `acc${r.int(r.chance(0.5) ? 5 : 400)}`, p = r.next();
  const s = r.amount(r.pick([1, 100, 5000, 1e7]), r.pick([0, 1, 2, 2, 2, 3])), sign = r.chance(0.5) ? "-" : "";
  let amount = D(sign + s);
  if (odd) {
    if (p < 0.05) amount = D(r.pick(["0", "-0", "0.00", "0E+3", "0E-6176", "1E+3", "1000", "1000.00", "1E-20", "9999999999999999999999999999999999", "0.3333333333333333333333333333333333", "NaN", "Infinity", "-Infinity", "1E+6000"]));
    else if (p < 0.08) amount = new Double(Number(s)); else if (p < 0.11) amount = Long.fromNumber(Math.trunc(Number(s))); else if (p < 0.13) amount = new Int32(Math.trunc(Number(s)) % 2 ** 31); else if (p < 0.14) amount = null; else if (p < 0.15) amount = [D(s), D("1.0")];
  }
  const doc = { _id: i, accountId: account, at: new Date(T0 + r.int(300 * DAY)), seq: i, amount, currency: r.pick(["INR", "INR", "USD", "EUR", "JPY"]), type: r.pick(["transfer", "fee", "deposit", "fx", "interest"]), tags: r.pick([[], ["a"], ["a", "b"], ["c", "b"]]), fee: { rate: D(r.amount(3, 4)), flat: r.int(5) }, memo: r.pick(["rent", "Rent", "salary", "", "électricité"]) };
  if (odd && p > 0.97) delete doc.currency; if (odd && p > 0.985) doc.type = null;
  return doc;
}

const amounts = ["0", "0.00", "10.50", "100", "-3.3", "1000", "4999.99", "123456.7", "1E+3"];
function filter(r, odd) {
  const one = () => r.pick([
    () => ({ accountId: `acc${r.int(8)}` }), () => ({ accountId: { $in: Array.from({ length: 1 + r.int(6) }, () => `acc${r.int(12)}`) } }),
    () => ({ amount: { [r.pick(["$gt", "$gte", "$lt", "$lte", "$eq", "$ne"])]: r.chance(0.7) ? D(r.pick(amounts)) : Number(r.pick(amounts)) } }),
    () => { const a = r.pick(amounts), b = r.pick(amounts); return { amount: { $gte: D(Math.min(a, b)), $lte: D(Math.max(a, b)) } }; },
    () => { const a = T0 + r.int(300 * DAY); return { at: { $gte: new Date(a), $lt: new Date(a + r.int(60 * DAY)) } }; },
    () => ({ currency: r.pick(["INR", "USD", "EUR", null, { $ne: "INR" }, { $exists: false }, { $nin: ["INR", "JPY"] }]) }), () => ({ type: r.pick(["fee", "fx", null, { $in: ["fee", null] }]) }), () => ({ tags: r.pick(["a", "b", { $all: ["a", "b"] }, { $size: 0 }, { $elemMatch: { $gt: "a" } }, []]) }),
    () => ({ "fee.rate": { $gt: D(r.amount(3, 2)) } }), () => ({ memo: r.pick([/^r/i, "rent", { $gt: "s" }, /t$/]) }),
    () => ({ $expr: { $gt: [{ $multiply: ["$fee.rate", "$fee.flat"] }, D("4.5")] } }), () => ({ $expr: { $lt: ["$amount", r.pick([D("5"), 5, "$fee.rate"])] } }), () => ({ amount: { $mod: [r.pick([5, 7]), 1] } }), () => ({ amount: { $type: r.pick(["decimal", "number", "double"]) } }),
  ])();
  const n = r.int(4), list = Array.from({ length: n }, one);
  return n > 1 && r.chance(0.2) ? { $or: list } : n > 1 ? { $and: list } : list[0] ?? {};
}
const num = (r) => r.pick(["$amount", "$amount", "$fee.rate", "$fee.flat", { $abs: "$fee.rate" }, { $multiply: ["$fee.rate", "$fee.flat"] }, { $round: ["$fee.rate", 1] }, { $cond: [{ $gt: ["$fee.flat", 2] }, "$fee.rate", 0] }, { $toDecimal: "$fee.flat" }, { $toDouble: "$fee.rate" }]);
const group = (r) => r.pick(["$accountId", "$currency", "$type", null, { c: "$currency", t: "$type" }, { $dateTrunc: { date: "$at", unit: r.pick(["month", "week", "day"]), timezone: r.pick(["UTC", "Asia/Kolkata", "America/New_York"]) } }, { y: { $year: "$at" }, m: { $month: "$at" } }, "$fee.flat", { $gte: ["$amount", 0] }, { $toLower: "$memo" }, { $concat: [{ $ifNull: [{ $first: "$tags" }, "-"] }, { $toString: { $size: { $cond: [{ $isArray: "$tags" }, "$tags", []] } } }] }, "$fee.rate"]);
const accumulator = (r) => r.pick([() => ({ $sum: num(r) }), () => ({ $sum: 1 }), () => ({ $avg: num(r) }), () => ({ $min: num(r) }), () => ({ $max: num(r) }), () => ({ $max: "$at" }), () => ({ $min: "$memo" }), () => ({ $stdDevPop: "$fee.flat" }), () => ({ $sum: { $cond: [{ $eq: ["$type", "fee"] }, num(r), 0] } }), () => ({ $minN: { n: 3, input: { $toDecimal: { $ifNull: ["$fee.rate", 0] } } } }), () => ({ $top: { sortBy: { amount: -1, _id: 1 }, output: ["$_id", "$amount"] } }), () => ({ $bottomN: { n: 2, sortBy: { at: 1, _id: 1 }, output: "$amount" } })])();
function question(r, odd) {
  const p = r.next(), f = filter(r, odd), sort = r.pick([{ amount: 1, _id: 1 }, { amount: -1, _id: -1 }, { at: -1, _id: 1 }, { accountId: 1, at: -1, _id: 1 }, { currency: 1, amount: -1, _id: 1 }, { "fee.rate": 1, _id: 1 }, { _id: 1 }]);
  if (p < 0.12) return ["count", f];
  if (p < 0.34) return ["find", f, { sort, limit: r.pick([1, 5, 40]), skip: r.pick([0, 0, 3, 200]), ...(r.chance(0.4) && { projection: r.pick([{ amount: 1 }, { _id: 0, accountId: 1, at: 1 }, { "fee.rate": 1 }, { x: { $add: ["$amount", "$fee.rate"] } }]) }) }];
  if (p < 0.39) return ["distinct", r.pick(["currency", "type", "accountId", "tags", "fee.flat"]), f];
  if (p < 0.75) return ["aggregate", [{ $match: f }, ...(r.chance(0.15) ? [{ $unwind: "$tags" }] : []), { $group: { _id: group(r), ...Object.fromEntries(["a", "b", "c"].slice(0, 1 + r.int(3)).map((k) => [k, accumulator(r)])) } }, ...(r.chance(0.3) ? [{ $match: { a: { $gt: 5 } } }] : []), { $sort: r.chance(0.3) ? { _id: -1 } : { _id: 1 } }, { $limit: 60 }]];
  if (p < 0.87) return ["aggregate", [{ $match: { $and: [f, { accountId: `acc${r.int(10)}` }] } }, { $setWindowFields: { ...(r.chance(0.5) && { partitionBy: "$currency" }), sortBy: r.pick([{ at: 1, _id: 1 }, { seq: 1 }]), output: { w: { [r.pick(["$sum", "$avg", "$min", "$max"])]: num(r), window: { documents: r.pick([["unbounded", "current"], [-3, 0], [-2, 2], ["unbounded", "unbounded"]]) } }, r: { $documentNumber: {} } } } }, { $sort: { _id: 1 } }, { $limit: 50 }, { $project: { w: 1, r: 1 } }]];
  if (p < 0.94) return ["aggregate", [{ $match: f }, { $sort: sort }, { $limit: 20 }, { $lookup: { from: "accounts", localField: "accountId", foreignField: "_id", as: "a" } }, { $set: { a: { $first: "$a.owner" }, t: { $add: ["$fee.rate", { $divide: ["$fee.flat", 3] }] }, s: { $toString: "$amount" } } }]];
  return ["aggregate", [{ $match: f }, { $facet: { n: [{ $count: "n" }], by: [{ $sortByCount: "$type" }, { $sort: { count: -1, _id: 1 } }], big: [{ $sort: { amount: -1, _id: 1 } }, { $limit: 3 }, { $project: { amount: 1 } }] } }]];
}
/** Which of equal amounts comes first (0.2 or 0.20), and the last digits of sums of fractions, depend on the order of reading, which neither
 *  database promises. So decimals lose their zeros and all numbers the digits after the 12th (doubles) and the 30th (decimals). */
function plain(x) {
  if (x instanceof Decimal128) { const m = /^(-?)(\d+)(?:\.(\d+))?(?:E([+-]\d+))?$/.exec(x.toString()); if (!m) return x; let digits = (m[2] + (m[3] ?? "")).replace(/^0+/, ""), e = Number(m[4] ?? 0) - (m[3]?.length ?? 0); if (digits.length > 30) { const cut = digits.length - 30; digits = String((BigInt(digits) + 5n * 10n ** BigInt(cut - 1)) / 10n ** BigInt(cut)); e += cut; } const t = digits.replace(/0+$/, ""); return t ? `${m[1]}${t}e${e + digits.length - t.length}` : "0"; }
  if (typeof x === "number" && !Number.isInteger(x)) return Number(x.toPrecision(12));
  if (Array.isArray(x)) return x.map(plain); if (x && Object.getPrototypeOf(x) === Object.prototype) return Object.fromEntries(Object.entries(x).map(([k, v]) => [k, plain(v)])); return x;
}
const ask = (c, [op, ...a]) => op === "count" ? c.countDocuments(a[0]) : op === "distinct" ? c.distinct(a[0], a[1]) : op === "find" ? c.find(a[0], a[1]).toArray() : c.aggregate(a[0]).toArray();

export async function queries({ ours, theirs, seedNumber = 1, steps = 600, documents = 40000 }) {
  const odd = seedNumber % 2 === 0, d = new Differences(Number(process.env.SHOW ?? 25)), clients = [await ours.connect(), await theirs.connect()], kinds = {};
  const dbs = clients.map((c) => c.db(`queries${seedNumber}`)), r = random(seedNumber);
  const docs = Array.from({ length: documents }, (_, i) => entry(r, i, odd)), accounts = Array.from({ length: 400 }, (_, i) => ({ _id: `acc${i}`, owner: `c${i % 90}` }));
  await Promise.all(dbs.map(async (db) => { await db.dropDatabase(); for (let i = 0; i < docs.length; i += 10000) await db.collection("e").insertMany(docs.slice(i, i + 10000)); await db.collection("accounts").insertMany(accounts); }));
  const both = async (what, work) => { const [a, b] = await Promise.all(dbs.map((db) => attempt(async () => plain(await work(db.collection("e")))))); d.check(what, a, b); const k = what.split(" ")[1]; kinds[k + (b?.error ? ` ! ${b.error}` : "")] = (kinds[k + (b?.error ? ` ! ${b.error}` : "")] ?? 0) + 1; };
  const indexes = [{ accountId: 1, at: -1 }, { amount: 1 }, { currency: 1, amount: -1 }, { tags: 1, at: 1 }, { "fee.rate": 1 }, { type: 1, at: 1, amount: 1 }];
  const asked = [];
  for (let i = 0; i < steps; i++) {
    if (i % Math.ceil(steps / 7) === Math.ceil(steps / 7) - 1) { const k = indexes[Math.floor(i / Math.ceil(steps / 7))]; if (k) await both(`${i} createIndex ${JSON.stringify(k)}`, (c) => c.createIndex(k)); }
    if (r.chance(0.12)) {
      const id = r.int(documents), n = r.pick([1, 30, 2000]), e = entry(r, documents + i, odd), w = r.int(5), x = D(r.amount(9)), set = { currency: r.pick(["INR", "GBP"]), type: "fee" };
      await both(`${i} write${w}`, (c) => [() => c.updateMany({ _id: { $gte: id, $lt: id + n }, amount: { $type: "number" } }, { $inc: { amount: x, "fee.flat": 1 } }), () => c.deleteMany({ _id: { $gte: id, $lt: id + Math.min(n, 50) } }), () => c.insertOne(e), () => c.updateMany({ _id: { $gte: id, $lt: id + n } }, { $set: set, $addToSet: { tags: "z" } }), () => c.updateMany({ _id: { $gte: id, $lt: id + n } }, [{ $set: { "fee.rate": { $round: [{ $multiply: ["$fee.rate", D("1.1")] }, 3] } } }])][w]());
    }
    const q = r.chance(0.25) && asked.length ? r.pick(asked) : question(r, odd); asked.push(q);
    await both(`${i} ${q[0]} ${JSON.stringify(q.slice(1))}`, (c) => ask(c, q));
  }
  await both("end find all", (c) => c.find().sort({ _id: 1 }).toArray());
  for (const c of clients) await c.close();
  return { name: `questions about ${documents} entries, seed ${seedNumber}${odd ? ", odd amounts" : ""}`, kinds, same: d.same, differences: d.list };
}
