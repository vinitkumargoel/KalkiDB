// A season of the marketplace: the same steps on both servers, one after the other, every answer and then all data compared.
// node day.js [seed] [steps]
import { connect, rng, attempt, differ, where, Tally, canon, plus, DAY } from "./lib.js";
import { make, load, START, DAYS, CITIES, LANGS, TEXTLANG, RATE, phrase, point, listing } from "./data.js";
import { Market } from "./market.js";
import { asker } from "./query.js";
const seed = +(process.argv[2] ?? 1), steps = +(process.argv[3] ?? 1500), s = await connect(`rentals_day${seed}`), names = Object.keys(s);
const data = make(seed), t = new Tally(`day.js ${seed}`); let clock = +START;
await Promise.all(names.map((n) => load(s[n].db, data)));
const m = names.map((n) => new Market(s[n].client, s[n].db, () => new Date(clock))), r = rng(seed * 31 + 7);
const { query, words } = asker(r);
let n = 0; const ids = () => r.int(data.listings.length), booking = () => (r.chance(0.5) && n ? `n${r.int(n)}` : `b${r.int(data.bookings.length)}`);
const STEPS = {
  search: [30, () => { const q = query(); return [q, (x) => x.search(q)]; }], facets: [8, () => { const q = query(); delete q.near; return [q, (x) => x.facets(q)]; }],
  pages: [5, () => { const q = { ...query(), sort: r.pick(["price", "dear", "new", "name", "city"]) }; if (q.near) delete q.near; const size = r.between(3, 25); return [{ ...q, size }, async (x) => { const out = []; let last; for (let i = 0; i < 4; i++) { const p = await x.page(q, last, size); out.push(p.map((l) => l._id)); if (p.length < size) break; last = p.at(-1); } return out; }]; }],
  book: [20, () => { const a = { id: `n${n++}`, listing: ids(), guest: r.int(400), from: plus(START, r.int(DAYS - 10)), nights: r.between(1, 7), cur: r.pick(Object.keys(RATE)) }; return [a, (x) => x.book(a)]; }],
  cancel: [6, () => { const b = booking(); return [b, (x) => x.cancel(b)]; }], move: [6, () => { const b = booking(), k = r.between(-5, 5); return [[b, k], (x) => x.move(b, k)]; }], block: [3, () => { const a = [ids(), plus(START, r.int(110)), r.between(1, 9)]; return [a, (x) => x.block(...a)]; }],
  calendar: [6, () => { const a = [ids(), plus(START, r.int(80)), r.between(5, 40)]; return [a, (x) => x.calendar(...a)]; }], gaps: [4, () => { const a = [r.some([...Array(600).keys()], 20), r.between(2, 12)]; return [a, (x) => x.gaps(...a)]; }], occupancy: [1, () => ["", (x) => x.occupancy()]],
  payouts: [2, () => { const d = plus(START, 30 * r.int(4)); return [d, async (x) => { await x.payouts_(d); return x.payouts.find().sort({ _id: 1 }).toArray(); }]; }], statement: [3, () => { const h = r.int(120); return [h, (x) => x.statement(h)]; }],
  review: [6, () => { const lang = r.pick(LANGS), v = { _id: `nr${n++}`, listing: ids(), guest: r.int(400), lang, language: TEXTLANG[lang], title: phrase(r, lang, 2), text: phrase(r, lang, 9), stars: r.between(1, 5), at: new Date(clock), helpful: 0 }; return [v, (x) => x.review(v)]; }],
  reviews: [10, () => { const lang = r.pick(LANGS), q = { ...r.pick([{ listing: ids() }, { lang }, { stars: r.between(1, 5) }, {}]), by: r.pick([{ title: 1 }, { title: -1 }, { stars: 1, title: 1 }]), collation: { locale: r.pick(["sv", "de", "tr", "cs", "pl", "hu", "ja", "da", "es@collation=traditional", "de@collation=phonebook", "simple"]) } }; if (q.collation.locale !== "simple") Object.assign(q.collation, r.pick([{}, { strength: 1 }, { strength: 2 }, { strength: 1, caseLevel: true }, { caseFirst: "upper" }, { alternate: "shifted" }])); if (r.chance(0.4)) q.title = r.pick([{ $gte: phrase(r, lang, 1) }, { $lt: phrase(r, lang, 1) }, phrase(r, lang, 1).toUpperCase(), { $in: [phrase(r, lang, 1), phrase(r, lang, 1)] }]); return [q, (x) => x.reviewsOf(q)]; }],
  findReviews: [6, () => { const w = words(); return [w, (x) => x.findReviews(...w)]; }], ranking: [1, () => ["", (x) => x.ranking()]], regions: [4, () => { const p = point(r, r.pick(CITIES), 0.4); return [p, (x) => x.regionsOf(p)]; }], byRegion: [1, () => ["", (x) => x.byRegion()]],
  reprice: [4, () => { const a = [r.int(120), r.pick([-10, 5, 12.5])]; return [a, (x) => x.reprice(...a)]; }], editRules: [5, () => { const a = [ids(), r.pick(["season", "weekend", "long stay"]), r.between(1, 9)]; return [a, (x) => x.editRules(...a)]; }], dropRules: [3, () => { const a = [ids(), plus(START, r.int(100))]; return [a, (x) => x.dropRules(...a)]; }],
  relist: [3, () => { const l = listing(r, ids()); return [l._id, (x) => x.listings.replaceOne({ _id: l._id }, l).then((y) => y.modifiedCount)]; }],
};
const bag = Object.entries(STEPS).flatMap(([k, [w]]) => Array(w).fill(k));
for (let i = 0; i < steps; i++) {
  const k = r.pick(bag), [args, f] = STEPS[k][1](); clock += r.int(3600e3);
  const [a, b] = [await attempt(() => f(m[0])), await attempt(() => f(m[1]))], d = differ(a, b);
  t.add(d, k, a, b, d === "same" ? "" : `step ${i} ${where(a.v, b.v)}\n${canon(args)}\n  mongodb ${canon(a.v).slice(0, 500)}\n  kalkidb ${canon(b.v).slice(0, 500)}`);
}
// how many keys an area or a wildcard index has is each server's own affair, and the fields of an upsert come in any order
for (const c of ["listings", "nights", "bookings", "reviews", "payouts"]) { const [a, b] = await Promise.all(m.map((x) => attempt(() => x.db.collection(c).find().sort({ _id: 1 }).toArray()))); t.add(differ(a, b).replace("order of fields", "same"), `all ${c}`, a, b, ""); const [p, q] = await Promise.all(m.map((x) => attempt(async () => (({ valid, nrecords, keysPerIndex: k }) => ({ valid, nrecords, keys: Object.keys(k).sort().map((i) => [i, /2dsphere|\$/.test(i) ? 0 : k[i]]) }))(await x.db.command({ validate: c }))))); t.add(differ(p, q), `validate ${c}`, p, q, canon([p.v, q.v])); }
t.print(+(process.env.SHOW ?? 1), 1500); process.exit(0);
