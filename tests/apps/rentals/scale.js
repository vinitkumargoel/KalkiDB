// A large marketplace: which searches are slower on KalkiDB, and which read more documents?
// node scale.js load [listings]     then     node scale.js [seed] [seconds]
import { connect, rng, attempt, differ, where, canon, plus } from "./lib.js";
import { listing, START, DAYS, INDEXES, LANGS, TEXTLANG, phrase, make, CITIES } from "./data.js";
import { Market } from "./market.js";
import { asker } from "./query.js";
const s = await connect("rentals_scale"), names = Object.keys(s);
if (process.argv[2] === "load") {
  const N = +(process.argv[3] ?? 60000), r = rng(99), seen = make(3, 1); await Promise.all(names.map((n) => s[n].db.dropDatabase())); const put = (c, l) => Promise.all(names.map((n) => l.length && s[n].db.collection(c).insertMany(l, { ordered: false })));
  await put("rates", seen.rates); await put("regions", seen.regions); let nights = [], reviews = [], bookings = [], t = Date.now();
  for (let i = 0; i < N; i += 2000) {
    const l = Array.from({ length: 2000 }, (_, k) => listing(r, i + k));
    for (const x of l) { if (x._id < N / 3) for (let d = r.int(20); d < DAYS; d += 4 + r.int(25)) { const id = `b${x._id}-${d}`, len = r.between(1, 4); for (let k = 0; k < len; k++) nights.push({ _id: `${x._id}:${d + k}`, listing: x._id, day: plus(START, d + k), state: "booked", booking: id }); bookings.push({ _id: id, listing: x._id, host: x.host, guest: r.int(20000), from: plus(START, d), to: plus(START, d + len), nights: len, state: "confirmed", cur: x.cur, paid: x.price, usd: x.usd * len }); } if (r.chance(0.8)) { const lang = r.pick(LANGS); reviews.push({ _id: `r${x._id}`, listing: r.int(N), guest: r.int(20000), lang, language: TEXTLANG[lang], title: phrase(r, lang, 2), text: phrase(r, lang, r.between(3, 14)), stars: r.between(1, 5), at: plus(START, r.int(DAYS)), helpful: r.int(30) }); } x.host = r.int(N / 5); }
    await Promise.all([put("listings", l), put("nights", nights), put("reviews", reviews), put("bookings", bookings)]); nights = []; reviews = []; bookings = [];
  }
  console.log("inserted", Date.now() - t, "ms");
  await Promise.all(names.map(async (n) => { const t = Date.now(); await Promise.all(Object.entries(INDEXES).map(([c, l]) => s[n].db.collection(c).createIndexes(l.map(([key, o]) => ({ key, name: Object.entries(key).flat().join("_"), ...o }))))); console.log(n, "indexes", Date.now() - t, "ms"); })); process.exit(0);
}
const seed = +(process.argv[2] ?? 1), secs = +(process.argv[3] ?? 45), r = rng(seed * 37), { query, words } = asker(r), m = names.map((n) => new Market(s[n].client, s[n].db)), sum = [0, 0], slow = []; let n = 0, other = 0;
const read = (e) => { let docs = 0, keys = 0, st = []; const walk = (x) => { if (Array.isArray(x)) x.forEach(walk); else if (x && typeof x === "object") { if (x.executionStats?.totalDocsExamined !== undefined) { docs += +x.executionStats.totalDocsExamined; keys += +x.executionStats.totalKeysExamined; } if (x.stage && !x.executionStages) st.push(x.indexName ? `${x.stage}(${x.indexName})` : x.stage); for (const [k, v] of Object.entries(x)) if (k !== "rejectedPlans" && k !== "allPlansExecution" && k !== "executionStats") walk(v); } }; walk(e); return `${docs} documents, ${keys} keys, ${st.slice(0, 5).join(" ")}`; };
const end = Date.now() + secs * 1000;
while (Date.now() < end) {
  const q = query(), kind = r.pick(["search", "search", "search", "facets", "page", "reviews", "text", "count"]); if (kind !== "search") delete q.near; let f;
  if (kind === "reviews") { const v = { stars: r.between(1, 5), by: r.pick([{ helpful: -1 }, { title: 1 }, { at: -1 }]), ...(r.chance(0.5) ? { lang: r.pick(LANGS) } : {}) }; if (r.chance(0.5)) delete v.stars; f = (x) => x.reviewsOf(v); f.q = v; } else if (kind === "text") { const w = words(); f = (x) => x.findReviews(...w); f.q = w; } else if (kind === "count") { const w = m[0].where(q); f = (x) => x.listings.countDocuments(w); f.q = w; } else if (kind === "page") { q.sort = r.pick(["price", "dear", "new"]); const last = { usd: r.int(400), changed: plus(START, -r.int(16)), _id: r.int(1000) }; f = (x) => x.page(q, last); f.q = [q, last]; } else { f = (x) => x[kind](q); f.q = q; }
  const a = await attempt(() => f(m[0])), b = await attempt(() => f(m[1])); n++; sum[0] += a.ms; sum[1] += b.ms; const d = differ(a, b);
  if (d !== "same" && d !== "error text") { other++; if (other < 4) console.log(`${d} | ${kind} ${where(a.v, b.v)}\n${canon(f.q)}`); }
  if (b.ms > 3 && b.ms > 1.7 * a.ms) { const t = [[], []]; for (let i = 0; i < 5; i++) for (const k of [0, 1]) t[k].push((await attempt(() => f(m[k]))).ms); const [x, y] = t.map((l) => l.sort((p, q) => p - q)[2]); if (y > 2 && y > 1.5 * x) slow.push([y / x, kind, x, y, f.q]); }
}
slow.sort((a, b) => b[0] - a[0]); console.log(`${n} searches, ${other} differ. MongoDB ${sum[0].toFixed(0)} ms, KalkiDB ${sum[1].toFixed(0)} ms. ${slow.length} slower on KalkiDB:`);
for (const [x, kind, a, b, q] of slow.slice(0, +(process.env.SHOW ?? 12))) { console.log(`${x.toFixed(1)}x ${kind}: MongoDB ${a.toFixed(1)} ms, KalkiDB ${b.toFixed(1)} ms  ${canon(q).slice(0, 700)}`); if (kind === "search" || kind === "facets" || kind === "page") for (const z of m) { let p; const real = z.listings.aggregate.bind(z.listings); z.listings = { aggregate: (g, o) => { p = [g, o]; return { toArray: () => [] }; } }; const [qq, last] = kind === "page" ? q : [q]; kind === "page" ? z.page(qq, last) : z[kind](qq); z.listings = z.db.collection("listings"); const o = p[1]?.collation ? { collation: p[1].collation } : {}; console.log("    ", read(await z.db.command({ explain: { aggregate: "listings", pipeline: p[0].slice(0, kind === "facets" ? 1 : undefined), cursor: {}, ...o }, verbosity: "executionStats" }))); } }
process.exit(0);
