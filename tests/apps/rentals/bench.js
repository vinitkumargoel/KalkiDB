// Speed of the marketplace's main operations on one server. bench.sh starts the servers and runs this for each.
// node bench.js <uri> <label> [seconds for each operation] [listings]
import { MongoClient } from "mongodb";
import { appendFileSync } from "node:fs";
import { rng, plus } from "./lib.js";
import { listing, INDEXES, START, DAYS, LANGS, TEXTLANG, phrase, make, ring, CITIES } from "./data.js";
import { Market } from "./market.js";
import { asker } from "./query.js";
const [uri, label, SECS = 2, N = 30000] = process.argv.slice(2), CLIENTS = 16;
const client = new MongoClient(uri, { maxPoolSize: CLIENTS, writeConcern: { w: "majority", j: true }, serverSelectionTimeoutMS: 20000 }); for (;;) try { await client.connect(); break; } catch { /* still starting */ }
await client.db("admin").command({ replSetInitiate: { _id: "rs0", members: [{ _id: 0, host: new URL(uri).host }] } }).catch(() => 0); while (!(await client.db("admin").command({ hello: 1 })).isWritablePrimary) await new Promise((r) => setTimeout(r, 100));
const db = client.db("rentals_bench"), m = new Market(client, db), out = (o) => { appendFileSync(process.env.OUT ?? "bench.jsonl", JSON.stringify({ label, ...o }) + "\n"); console.log(label, JSON.stringify(o)); };
await db.dropDatabase(); let t = performance.now(), docs = 0; const stays = []; const r0 = rng(99);
for (let i = 0; i < N; i += 1000) {
  const l = Array.from({ length: 1000 }, (_, k) => listing(r0, i + k)), nights = [], bookings = [], reviews = [];
  for (const x of l) { x.host = r0.int(N / 5); if (x._id < N / 2) for (let d = r0.int(20); d < DAYS; d += 4 + r0.int(25)) { const id = `b${x._id}-${d}`, len = r0.between(1, 4); for (let k = 0; k < len; k++) nights.push({ _id: `${x._id}:${d + k}`, listing: x._id, day: plus(START, d + k), state: "booked", booking: id }); bookings.push({ _id: id, listing: x._id, host: x.host, guest: r0.int(20000), from: plus(START, d), to: plus(START, d + len), nights: len, state: "confirmed", cur: x.cur, paid: x.price, usd: x.usd * len }); } if (r0.chance(0.8)) { const lang = r0.pick(LANGS); reviews.push({ _id: `r${x._id}`, listing: r0.int(N), guest: r0.int(20000), lang, language: TEXTLANG[lang], title: phrase(r0, lang, 2), text: phrase(r0, lang, r0.between(3, 14)), stars: r0.between(1, 5), at: plus(START, r0.int(DAYS)), helpful: r0.int(30) }); } }
  stays.push(...bookings.map((x) => x._id)); await Promise.all([["listings", l], ["nights", nights], ["bookings", bookings], ["reviews", reviews]].map(([c, x]) => { docs += x.length; return x.length && db.collection(c).insertMany(x, { ordered: false }); }));
}
const seen = make(3, 1); await db.collection("rates").insertMany(seen.rates); await db.collection("regions").insertMany(seen.regions); let ms = performance.now() - t; out({ op: "load documents", n: docs, perSecond: Math.round(docs / ms * 1000), clients: 1 });
t = performance.now(); for (const [c, l] of Object.entries(INDEXES)) await db.collection(c).createIndexes(l.map(([key, o]) => ({ key, name: Object.entries(key).flat().join("_"), ...o }))); out({ op: "build all 24 indexes", seconds: +((performance.now() - t) / 1000).toFixed(2), clients: 1 });
let id = 0; const q = (r, o) => { const c = r.pick(CITIES); return { area: { type: "Polygon", coordinates: [ring(r, c.at, 0.08, 6)] }, price: [r.int(60), 150 + r.int(500)], amenities: ["wifi"], ...o }; };
const OPS = {
  "search: map, dates, price, amenity": (r) => { const x = q(r, { from: plus(START, r.int(100)), nights: r.between(2, 7) }); return () => m.search(x); },
  "search: nearest 20 with dates": (r) => { const x = { near: { at: r.pick(CITIES).at, max: 5000 }, from: plus(START, r.int(100)), nights: 3 }; return () => m.search(x); },
  "search: words, best first": (r) => { const l = r.pick(["en", "de", "fr", "sv", "tr"]), x = { words: phrase(r, l, 2), language: TEXTLANG[l], sort: "score", price: [20, 400] }; return () => m.search(x); },
  "search: delivery area on the map": (r) => { const x = { touches: q(r).area, sort: "price" }; return () => m.search(x); },
  "facet counts for a map": (r) => { const x = q(r, { amenities: [] }); return () => m.facets(x); },
  "next page of results": (r) => { const last = { usd: r.int(300), _id: r.int(N) }; return () => m.page({ sort: "price" }, last); },
  "calendar of a listing": (r) => { const l = r.int(N / 2); return () => m.calendar(l, plus(START, 30), 30); },
  "reviews in a language's order": (r) => { const x = { lang: r.pick(LANGS), by: { title: 1 }, collation: { locale: "de", strength: 2 } }; return () => m.reviewsOf(x); },
  "search in reviews": (r) => { const l = r.pick(["en", "de", "fr", "sv", "tr"]), w = phrase(r, l, 2); return () => m.findReviews(w, TEXTLANG[l]); },
  "book a stay (transaction)": (r) => { const x = { id: `x${id++}`, listing: r.int(N), guest: r.int(9999), from: plus(START, r.int(110)), nights: r.between(1, 5), cur: "EUR" }; return () => m.book(x); },
  "cancel a stay (transaction)": () => { const x = stays.pop(); return () => m.cancel(x); },
  "change a price": (r) => { const l = r.int(N), usd = r.int(900); return () => m.listings.updateOne({ _id: l }, { $set: { usd, changed: new Date() } }); },
  "write a review, update stars": (r) => { const lang = r.pick(LANGS), v = { _id: `y${id++}`, listing: r.int(N), lang, language: TEXTLANG[lang], title: phrase(r, lang, 2), text: phrase(r, lang, 9), stars: r.between(1, 5), at: new Date(), helpful: 0 }; return () => m.review(v); },
  "report: occupancy by city and week": () => () => m.occupancy(), "report: payouts of a month": (r) => { const d = plus(START, 30 * r.int(3)); return () => m.payouts_(d); },
};
for (const [op, prepare] of Object.entries(OPS)) {
  const alone = op.startsWith("report"), clients = alone ? 1 : CLIENTS, took = []; let on = false, end = Infinity; const errors = {};
  const one = async (k) => { const r = rng(k * 77 + 5); while (performance.now() < end) { const f = prepare(r), t = performance.now(); try { await f(); } catch (e) { errors[e.code ?? e.message] = (errors[e.code ?? e.message] ?? 0) + 1; } if (on) took.push(performance.now() - t); } };
  const all = Array.from({ length: clients }, (_, k) => one(k)); await new Promise((r) => setTimeout(r, alone ? 0 : 400)); on = true; const t = performance.now(); end = t + SECS * 1000 * (alone ? 1.3 : 1); await Promise.all(all); const s = (performance.now() - t) / 1000; took.sort((a, b) => a - b);
  out({ op, clients, n: took.length, perSecond: +(took.length / s).toFixed(1), p50: +took[took.length >> 1].toFixed(2), p99: +took[Math.min(took.length - 1, Math.floor(took.length * 0.99))].toFixed(2), ...(Object.keys(errors).length ? { errors } : {}) });
}
await client.close();
