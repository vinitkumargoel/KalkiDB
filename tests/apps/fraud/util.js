// Shared by all parts: seeded random numbers, one text for a value so that two servers can be compared, and invented people.
import { MongoClient, Decimal128, Long, BSON } from "mongodb";
export const { EJSON } = BSON;
export const URIS = {
  mongodb: process.env.MONGODB || `mongodb://127.0.0.1:${process.env.PM || 27118}/?directConnection=true`,
  kalkidb: process.env.KALKIDB || `mongodb://127.0.0.1:${process.env.PK || 27119}/?directConnection=true`,
};
export const connect = (which) => MongoClient.connect(URIS[which], { promoteValues: true, maxPoolSize: 64 });

export function rng(seed) {
  let a = seed >>> 0;
  const f = () => { a = (a + 0x6d2b79f5) | 0; let t = Math.imul(a ^ (a >>> 15), 1 | a); t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t; return ((t ^ (t >>> 14)) >>> 0) / 4294967296; };
  f.int = (lo, hi) => lo + Math.floor(f() * (hi - lo + 1));
  f.pick = (l) => l[Math.floor(f() * l.length)];
  f.chance = (p) => f() < p;
  f.sample = (l, n) => { const c = [...l], o = []; while (o.length < n && c.length) o.push(c.splice(Math.floor(f() * c.length), 1)[0]); return o; };
  return f;
}

// One text for a value. Doubles keep 11 digits, because the order of adding is up to the server.
export function canon(v, { keys = false, types = true } = {}) {
  const walk = (x) => {
    if (x === undefined) return "undefined";
    if (x === null) return "null";
    if (typeof x === "number") return Number.isInteger(x) ? String(x) : String(Number(x.toPrecision(11)));
    if (typeof x === "string") return JSON.stringify(x);
    if (typeof x === "boolean") return String(x);
    if (typeof x === "bigint") return types ? `L${x}` : String(x);
    if (x instanceof Date) return `D(${isNaN(x) ? "bad" : x.toISOString()})`;
    if (x instanceof Map) x = Object.fromEntries(x);
    if (x._bsontype === "Long") return types ? `L${x}` : String(x);
    if (x._bsontype === "Int32" || x._bsontype === "Double") return walk(x.value);
    if (x._bsontype === "Decimal128") return `M(${String(x).replace(/^(-?\d+\.\d{12})\d+$/, "$1")})`; // the last digits of a sum depend on its order
    if (x._bsontype) return EJSON.stringify(x, { relaxed: false });
    if (Array.isArray(x)) return "[" + x.map(walk).join(",") + "]";
    let e = Object.entries(x);
    if (keys) e = e.sort((a, b) => (a[0] < b[0] ? -1 : 1));
    return "{" + e.map(([k, y]) => JSON.stringify(k) + ":" + walk(y)).join(",") + "}";
  };
  return walk(v);
}
export const dec = (cents) => Decimal128.fromString((cents / 100).toFixed(2));
export const long = (n) => Long.fromNumber(n);
export const T0 = Date.UTC(2026, 2, 1);
export const MIN = 60e3, HOUR = 3600e3, DAY = 86400e3;

export const CITIES = [["London", "GB", -0.1276, 51.5072], ["Paris", "FR", 2.3522, 48.8566], ["New York", "US", -74.006, 40.7128], ["Mumbai", "IN", 72.8777, 19.076],
  ["Suva", "FJ", 178.4419, -18.1416], ["Apia", "WS", -171.7514, -13.8507], ["Tromso", "NO", 18.9553, 69.6492], ["Lagos", "NG", 3.3792, 6.5244], ["Sao Paulo", "BR", -46.6333, -23.5505], ["Sydney", "AU", 151.2093, -33.8688]];
export const CATS = ["grocery", "travel", "electronics", "gambling", "crypto", "fuel", "Jewellery", "dining"];

/** A payment nobody made. Some fields are missing, null or of another type now and then, as in real feeds. */
export function payment(r, i, world) {
  const ring = r.chance(0.08), a = ring ? r.int(0, 19) : r.int(0, world.accounts - 1);
  const c = r.chance(0.9) ? CITIES[a % CITIES.length] : r.pick(CITIES);
  const cents = r.chance(0.05) ? r.int(100000, 900000) : r.int(99, 30000);
  const p = {
    _id: `p${String(i).padStart(7, "0")}`, seq: long(i), acct: `a${a}`, card: `c${a}-${r.int(0, 2)}`, device: ring ? `dr${r.int(0, 3)}` : r.chance(0.02) ? `d${r.int(0, world.accounts - 1)}` : `d${a}`,
    ip: `10.${a % 7}.${r.int(0, ring ? 2 : 40)}.${r.int(1, 5)}`, merchant: { id: `m${r.int(0, 199)}`, cat: r.pick(CATS), country: c[1] },
    amount: dec(cents), cents, cur: r.pick(["USD", "EUR", "GBP", "INR"]), ts: new Date(world.t0 + i * world.step + r.int(0, 50000)),
    loc: { type: "Point", coordinates: [Math.max(-180, Math.min(180, +(c[2] + (r() - 0.5) * 0.5).toFixed(5))), +(c[3] + (r() - 0.5) * 0.5).toFixed(5)] },
    channel: r.pick(["pos", "web", "app", "atm"]), risk: Math.round(r() * 1000) / 10, tries: r.int(0, 6),
    items: Array.from({ length: r.int(0, 4) }, () => ({ sku: `s${r.int(0, 50)}`, qty: r.int(1, 5), price: r.int(1, 400) / 4, tags: r.sample(["gift", "digital", "resale", "luxury"], r.int(0, 2)) })),
    flags: r.sample(["vpn", "proxy", "new_device", "night", "roaming", "emulator"], r.int(0, 3)),
    meta: { ua: r.pick(["ios", "android", "firefox", "curl/8", "Ünïcode"]), v: r.pick([1, 2, 2.5, "2", null, true, long(3)]) },
  };
  if (r.chance(0.06)) delete p.device;
  if (r.chance(0.05)) p.tries = null;
  if (r.chance(0.04)) delete p.tries;
  if (r.chance(0.03)) p.risk = r.pick([null, "high", NaN, long(50), dec(4210), -0.0]);
  if (r.chance(0.03)) p.flags = r.pick([null, "vpn", []]);
  if (r.chance(0.03)) delete p.meta;
  if (r.chance(0.02)) p.merchant = r.pick([null, { id: "m1" }, { id: "m2", cat: null, country: "US" }]);
  return p;
}
