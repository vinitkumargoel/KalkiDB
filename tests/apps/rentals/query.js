// A guest's random search: some of map, dates, price, amenities, words and order.
import { plus } from "./lib.js";
import { START, DAYS, CITIES, AMENITIES, TYPES, WORDS, LANGS, TEXTLANG, phrase, point, ring } from "./data.js";
export function asker(r) {
const area = (c) => { const k = r.pick([0.03, 0.08, 0.2]); return { type: "Polygon", coordinates: [ring(r, c.at, k, r.between(3, 8))] }; };
const words = () => { const l = r.pick(LANGS); return [phrase(r, l, r.between(1, 3)) + (r.chance(0.2) ? ` -${r.pick(WORDS[l].split(" "))}` : ""), r.chance(0.5) ? TEXTLANG[l] : undefined]; };
function query() {
  const c = r.pick(CITIES), q = {};
  const g = r.int(6); if (g === 0) q.area = area(c); if (g === 1) q.around = { at: c.at, km: r.pick([1, 5, 20]) }; if (g === 2) q.near = { at: c.at, max: r.pick([undefined, 3000, 20000]), min: r.pick([undefined, undefined, 500]), key: r.pick(["loc", "loc", "doors.at"]) }; if (g === 3) q.touches = r.chance(0.7) ? area(c) : point(r, c);
  if (!q.near && r.chance(0.25)) [q.words, q.language] = words();
  if (r.chance(0.5)) q.price = [r.int(100), r.between(100, 900)]; if (r.chance(0.3)) q.amenities = r.some(AMENITIES, r.between(1, 2)); if (r.chance(0.2)) q.anyOf = [r.pick(AMENITIES), { beds: { $gte: r.int(8) } }, ...(r.chance(0.3) ? [{ "rules.pct": { $lt: 0 } }] : [])];
  if (r.chance(0.2)) q.guests = r.between(1, 8); if (r.chance(0.2)) q.types = r.some(TYPES, 2); if (r.chance(0.15)) q.attrs = r.pick([{ pets: "cat" }, { floor: { $gt: 1 } }, { "area.m2": { $gte: 60 } }, { eco: true }, { bath: { $exists: true } }]);
  if (r.chance(0.5)) { q.from = plus(START, r.int(DAYS - 12)); q.nights = r.between(1, 10); }
  q.sort = r.pick(["price", "dear", "new", "name", "city", ...(q.words ? ["score", "score"] : [])]); if (r.chance(0.35)) { q.locale = r.pick(["sv", "de", "tr", "cs", "pl", "ja", "fr_CA", "nb", "es", "hu"]); q.strength = r.between(1, 3); }
  return q;
}
return { query, words, area };
}
