// Made-up listings, calendars, bookings, reviews and exchange rates. The same seed gives the same data.
import { BSON } from "mongodb";
import { rng, dec, DAY, day, plus } from "./lib.js";
const { Int32, Long, Double } = BSON;
export const START = day("2027-03-20"), DAYS = 120;                       // over the change to summer time in Europe
export const CITIES = [
  { name: "Lisboa", at: [-9.14, 38.72], cur: "EUR", tz: "Europe/Lisbon", lang: "pt" }, { name: "Kraków", at: [19.94, 50.06], cur: "PLN", tz: "Europe/Warsaw", lang: "pl" },
  { name: "Göteborg", at: [11.97, 57.71], cur: "SEK", tz: "Europe/Stockholm", lang: "sv" }, { name: "Taveuni", at: [179.99, -16.85], cur: "FJD", tz: "Pacific/Fiji", lang: "en" },   // on the 180th meridian
  { name: "İstanbul", at: [28.98, 41.01], cur: "TRY", tz: "Europe/Istanbul", lang: "tr" }, { name: "京都", at: [135.77, 35.01], cur: "JPY", tz: "Asia/Tokyo", lang: "ja" },
  { name: "Tromsø", at: [18.96, 69.65], cur: "NOK", tz: "Europe/Oslo", lang: "nb" }, { name: "Česky Krumlov", at: [14.32, 48.81], cur: "CZK", tz: "Europe/Prague", lang: "cs" },
];
export const AMENITIES = ["wifi", "pool", "Pool", "kitchen", "sauna", "parking", "sea view", "crib", "ramp", "a/c", "fireplace", "bbq"];
export const TYPES = ["flat", "house", "cabin", "boat", "room"];
export const WORDS = {
  en: "cozy cottages near the beach quiet garden running water beautiful views lovely host sleeping walks", de: "gemütliche Ferienwohnung Straße ruhig schöne Häuser Garten Frühstück Nähe Küche größer", fr: "appartement près de la plage élève château forêt très calme cœur hôtes été",
  pt: "apartamento praia coração avó avô casas bonitas vistas informação jardim", pl: "mieszkanie łąka żółw źródło łódź piękny widok gospodarz", sv: "stuga ån ö ängen äpple zon mysig nära havet stugor", tr: "ışık deniz İstanbul ılık iyi güzel ev çiçek şehir", cs: "chata chalupa hora zahrada čistý cesta řeka", nb: "hytte fjord øy ås ærlig utsikt hyttene",
  es: "casa playa niño nube ñandú llama luz habitaciones vistas", ja: "京都 町家 静か 庭 さくら サクラ", hu: "csend cukor ház szép gyönyörű kert", nl: "huisje aan zee ijs rustig mooie tuinen",
};
export const LANGS = Object.keys(WORDS);
export const TEXTLANG = { en: "english", de: "german", fr: "french", pt: "portuguese", sv: "swedish", tr: "turkish", nb: "norwegian", es: "spanish", hu: "hungarian", nl: "dutch", pl: "none", cs: "none", ja: "none" };
export const phrase = (r, lang, n) => Array.from({ length: n }, () => r.pick(WORDS[lang].split(" "))).join(" ");
const lng = (x) => { const y = ((x + 540) % 360) - 180; return +y.toFixed(6); };
export const point = (r, city, spread = 0.12) => ({ type: "Point", coordinates: [lng(city.at[0] + (r() - 0.5) * 2 * spread), +(city.at[1] + (r() - 0.5) * spread).toFixed(6)] });
export const ring = (r, [x, y], size, n) => { const p = Array.from({ length: n }, (_, i) => { const a = (2 * Math.PI * i) / n, s = size * (0.5 + r() * 0.5); return [lng(x + Math.cos(a) * s), +(y + (Math.sin(a) * s) / 2).toFixed(6)]; }); return [...p, p[0]]; };
export function listing(r, i) {
  const c = r.pick(CITIES), lang = r.chance(0.6) ? c.lang : r.pick(LANGS), price = c.cur === "JPY" ? r.between(30, 900) * 100 : r.between(1500, 90000) / 100;
  const l = {
    _id: i, host: r.int(120), name: phrase(r, lang, r.between(1, 3)), about: phrase(r, lang, r.between(4, 12)), language: TEXTLANG[lang], lang, city: c.name, type: r.pick(TYPES),
    loc: point(r, c), amenities: r.some(AMENITIES, r.int(7)), beds: r.between(1, 8), guests: r.between(1, 12), cur: c.cur, tz: c.tz,
    price: r.pick([dec(price.toFixed(2)), dec(price.toFixed(2)), new Double(price), new Int32(Math.round(price)), Long.fromNumber(Math.round(price))]),
    usd: +(price / RATE[c.cur]).toFixed(2), stars: { n: 0, sum: 0 }, status: r.pick(["live", "live", "live", "paused", "draft"]), changed: new Date(+START - r.int(400) * 3600e3), v: 0,
    rules: Array.from({ length: r.int(4) }, () => { const a = r.int(DAYS); return { kind: r.pick(["season", "weekend", "long stay"]), from: plus(START, a), to: plus(START, a + r.between(3, 40)), pct: r.pick([-20, -10, 15, 25.5, 50]), min: r.between(1, 7) }; }),
    attrs: Object.fromEntries(r.some(["floor", "area", "pets", "bath", "eco"], r.int(5)).map((k) => [k, r.pick([1, 2.5, "yes", true, null, ["cat", "dog"], { m2: r.between(20, 200) }])])),
  };
  if (r.chance(0.4)) l.zone = r.chance(0.8) ? { type: "Polygon", coordinates: [ring(r, l.loc.coordinates, 0.05, r.between(3, 7))] } : { type: "LineString", coordinates: [l.loc.coordinates, point(r, c).coordinates] };
  if (r.chance(0.3)) l.instant = r.chance(0.5);
  if (r.chance(0.1)) delete l.beds;
  if (r.chance(0.05)) l.guests = null;
  if (r.chance(0.3)) l.doors = Array.from({ length: r.between(1, 3) }, (_, k) => ({ at: point(r, c), floor: k }));          // several entrances: a geo index with several keys
  if (r.chance(0.3)) l.grid = [r.int(200) - 100, r.int(200) - 100];
  return l;
}
export const RATE = { EUR: 0.92, PLN: 3.9, SEK: 10.4, FJD: 2.25, TRY: 34.5, JPY: 151.3, NOK: 10.9, CZK: 23.1, USD: 1 };
export const DIGITS = { JPY: 0 };
export function make(seed, n = 600) {
  const r = rng(seed), listings = Array.from({ length: n }, (_, i) => listing(r, i)), nights = [], bookings = [], reviews = [], rates = [];
  for (const cur of Object.keys(RATE)) for (let d = 0; d < DAYS; d++) if (cur === "USD" || r.chance(0.7)) rates.push({ _id: `${cur}:${d}`, cur, day: plus(START, d), rate: dec((RATE[cur] * (cur === "USD" ? 1 : 0.95 + r() * 0.1)).toFixed(6)) });
  let b = 0;
  for (const l of listings) for (let d = r.int(10); d < DAYS;) {
    const len = r.between(1, 9), blocked = r.chance(0.15);
    if (r.chance(0.5)) {
      const id = `b${b++}`, total = +(l.usd * len).toFixed(2);
      for (let k = d; k < Math.min(DAYS, d + len); k++) nights.push({ _id: `${l._id}:${k}`, listing: l._id, day: plus(START, k), state: blocked ? "blocked" : "booked", ...(blocked ? {} : { booking: id }) });
      if (!blocked) {
        const guest = r.int(400);
        bookings.push({ _id: id, listing: l._id, host: l.host, guest, from: plus(START, d), to: plus(START, d + len), nights: len, state: r.pick(["confirmed", "confirmed", "confirmed", "cancelled"]), cur: l.cur, paid: dec((total * RATE[l.cur]).toFixed(DIGITS[l.cur] ?? 2)), usd: total, made: new Date(+START + (d - r.int(60)) * DAY + r.int(86400) * 1000) });
        if (r.chance(0.6)) { const lang = r.pick(LANGS); reviews.push({ _id: `r${b}`, listing: l._id, guest, lang, language: TEXTLANG[lang], title: phrase(r, lang, r.between(1, 2)), text: phrase(r, lang, r.between(2, 14)), stars: r.between(1, 5), at: plus(START, d + len + r.int(9)), helpful: r.int(30), ...(r.chance(0.3) ? { replies: Array.from({ length: r.between(1, 3) }, (_, k) => ({ by: r.int(120), at: plus(START, d + len + k), language: TEXTLANG[lang], text: phrase(r, lang, 3) })) } : {}) }); }
      }
    }
    d += len + r.int(6);
  }
  const regions = CITIES.flatMap((c, i) => [0.05, 0.12, 0.3].map((s, k) => ({ _id: i * 3 + k, city: c.name, name: `${c.name} ${["centre", "area", "region"][k]}`, shape: r.chance(0.5) ? { type: "Polygon", coordinates: [ring(r, c.at, s, r.between(4, 9))] } : { type: "MultiPolygon", coordinates: [[ring(r, c.at, s, 5)], [ring(r, [c.at[0] + s * 2.5, c.at[1]], s, 4)]] } })));
  return { listings, nights, bookings, reviews, rates, regions };
}
export const INDEXES = {
  listings: [[{ loc: "2dsphere", status: 1, price: 1 }], [{ status: 1, loc: "2dsphere", type: 1 }, { partialFilterExpression: { status: "live" }, name: "live_near" }], [{ zone: "2dsphere" }], [{ "doors.at": "2dsphere", beds: 1 }], [{ grid: "2d", type: 1 }, { min: -100, max: 100 }],
    [{ status: 1, name: "text", about: "text" }, { weights: { name: 5 }, language_override: "language", name: "words" }], [{ amenities: 1, price: 1 }], [{ city: 1, price: 1, _id: 1 }], [{ name: 1, _id: 1 }, { collation: { locale: "sv", strength: 1 }, name: "name_sv" }], [{ "attrs.$**": 1 }], [{ changed: -1, _id: -1 }], [{ host: 1, status: 1, usd: -1 }], [{ "rules.from": 1, "rules.to": 1 }]],
  nights: [[{ listing: 1, day: 1 }, { unique: true }], [{ day: 1, listing: 1 }, { partialFilterExpression: { state: "booked" } }]],
  bookings: [[{ listing: 1, from: 1, to: 1 }], [{ guest: 1, from: -1 }], [{ host: 1, state: 1, to: 1 }]],
  reviews: [[{ listing: 1, at: -1 }], [{ title: "text", text: "text", "replies.text": "text" }, { name: "words" }], [{ lang: 1, title: 1 }, { collation: { locale: "de", strength: 2 }, name: "title_de" }], [{ stars: 1, helpful: -1, _id: 1 }]],
  rates: [[{ cur: 1, day: 1 }, { unique: true }]], regions: [[{ shape: "2dsphere" }]],
};
export async function load(db, d, indexes = INDEXES) {
  await db.dropDatabase();
  for (const [c, docs] of Object.entries(d)) { for (let i = 0; i < docs.length; i += 5000) await db.collection(c).insertMany(docs.slice(i, i + 5000)); for (const [k, o] of indexes?.[c] ?? []) await db.collection(c).createIndex(k, o); }
}
