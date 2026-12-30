// The same life of a small game world on both servers, step by step. Every answer is compared, then all that is stored and all change events.
// node workload.mjs [seed] [steps]
import { open, Rng, Differences, show, loose, failure, sameState } from "./lib.mjs";
import { Game, setup, audit, RARITIES, REGIONS } from "./game.mjs";
const seed = +(process.argv[2] || 1), steps = +(process.argv[3] || 1500), diff = new Differences(), name = `game_${seed}`;
const sides = await Promise.all(["mongodb", "kalkidb"].map(async (w) => { const client = await open(w), db = client.db(name); await db.dropDatabase(); await setup(db); await db.command({ collMod: "inventories", changeStreamPreAndPostImages: { enabled: true } }); const g = new Game(client, db, new Rng(seed)); const from = (await db.command({ ping: 1 })).operationTime; return { g, db, client, from }; }));
let same = 0; const counts = {}, errors = {}, R = new Rng(seed + 1000);
async function both(label, detail, f) {
  const [a, b] = await Promise.all(sides.map(async ({ g }) => { try { return { ok: await f(g) }; } catch (e) { if (["TypeError", "ReferenceError"].includes(e.name)) throw e; return e.name === "Refused" ? { refused: e.message } : failure(e); } }));
  counts[label] = (counts[label] || 0) + 1; if (b.failed) errors[`${label} ${b.failed} ${b.text.slice(0, 70)}`] = (errors[`${label} ${b.failed} ${b.text.slice(0, 70)}`] || 0) + 1;
  if (show(a) === show(b)) same++; else diff.add(`${label}${loose(a) === loose(b) ? " (order of fields)" : ""}`, detail, a, b);
  return b.ok;
}
await both("catalogue", {}, (g) => g.catalogue());
const players = [], uids = new Map(), trades = [], auctions = [], live = [], guilds = [];
for (let i = 0; i < 24; i++) { const p = await both("register", i, (g) => g.register(`Hero${i}`)); players.push(p._id); }
await both("name taken", {}, (g) => g.register("hERO3"));
const someone = () => R.pick(players), K = sides[1].db, one = async (p, f = {}) => { const v = await K.collection("inventories").findOne({ _id: p }); const l = v.bags.flatMap((b) => b.items).filter((i) => !f.free || !i.bound); return l.length ? R.pick(l) : null; };
const acts = {
  save: [25, async () => { const p = someone(), d = { x: R.int(1000), y: R.int(1000), hp: R.int(100), xp: R.int(3000), combo: R.int(50), badge: R.chance(0.2) ? R.int(31) : undefined, map: R.chance(0.1) ? R.pick(["town", "cave"]) : undefined }; await both("save", [p, d], (g) => g.save(p, d)); }],
  heartbeat: [3, async () => { const p = someone(); await both("heartbeat", p, async (g) => { const r = await g.heartbeat(p); return [r.matchedCount, r.upsertedCount]; }); }],
  level: [4, async () => { const p = someone(); await both("levelUp", p, (g) => g.levelUp(p)); }],
  buff: [5, async () => { const p = someone(), k = R.pick(["haste", "rage", "ward", "luck", "stone", "feast"]), m = R.int(90); await both("buff", [p, k, m], (g) => g.buff(p, k, m)); }],
  expire: [2, () => both("expireBuffs", {}, (g) => g.expireBuffs())],
  quest: [4, async () => { const p = someone(), id = `k${R.int(4)}`, n = [R.range(1, 4), R.range(1, 6)]; await both("quest", [p, id], (g) => g.quest(p, id, n)); }],
  progress: [8, async () => { const p = someone(), id = `k${R.int(4)}`, s = R.int(3), n = R.int(4); await both("progress", [p, id, s, n], (g) => g.progress(p, id, s, n)); }],
  claim: [4, async () => { const p = someone(), id = `k${R.int(4)}`, n = R.int(200); await both("claim", [p, id], (g) => g.claim(p, id, n)); }],
  move: [5, async () => { const p = someone(), i = await one(p), to = R.pick(["main", "craft", "stash"]); if (i) await both("move", [p, i.uid, to], (g) => g.move(p, i.uid, to)); }],
  wear: [5, async () => { const p = someone(), n = R.range(1, 9); await both("wear", [p, n], (g) => g.wear(p, "x", n)); }],
  socket: [4, async () => { const p = someone(), i = await one(p), gem = { def: `g${R.int(9)}`, lvl: R.int(5), runes: [{ r: R.pick(["ka", "lo"]), p: R.int(9) }] }; if (i) await both("socket", [p, i.uid], (g) => g.socket(p, i.uid, 0, gem)); }],
  runes: [3, async () => { const p = someone(), r = R.pick(["ka", "lo", "mi", "ne"]); await both("upgradeRunes", [p, r], (g) => g.upgradeRunes(p, r)); }],
  reroll: [3, async () => { const p = someone(), i = await one(p), a = i?.affixes[0], v = R.int(60); if (a) await both("reroll", [p, i.uid, a.k, v], (g) => g.reroll(p, i.uid, a.k, v)); }],
  sort: [2, async () => { const p = someone(), n = R.int(4); await both("sortBag", [p, n], (g) => g.sortBag(p, n)); }],
  salvage: [2, async () => { const p = someone(), r = R.pick(RARITIES); await both("salvage", [p, r], (g) => g.salvage(p, r)); }],
  kill: [8, async () => { const p = someone(), b = `boss${R.int(12)}`, l = R.next(); await both("kill", [p, b, l], (g) => g.kill(p, b, l)); }],
  offer: [5, async () => { const a = someone(), b = someone(); if (a === b) return; const x = await one(a), y = await one(b), gold = R.int(400); if (x && y) { const t = await both("offer", [a, b], (g) => g.offer(a, b, [x.uid], [y.uid], gold)); if (t) trades.push(t._id); } }],
  accept: [5, async () => { if (trades.length) { const t = R.pick(trades); await both("accept", t, (g) => g.accept(t)); } }],
  sell: [6, async () => { const p = someone(), i = await one(p, { free: true }), min = R.range(1, 100), m = R.range(5, 300), buy = R.chance(0.7) ? min * R.range(2, 5) : null; if (i) { const a = await both("sell", [p, i.uid, min], (g) => g.sell(p, i.uid, min, buy, m)); if (a) auctions.push(a._id); } }],
  bid: [9, async () => { if (auctions.length) { const a = R.pick(auctions.slice(-15)), p = someone(), n = R.int(300); await both("bid", [p, a, n], (g) => g.bid(p, a, n)); } }],
  buyout: [3, async () => { if (auctions.length) { const a = R.pick(auctions.slice(-15)), p = someone(); await both("buyout", [p, a], (g) => g.buyout(p, a)); } }],
  close: [3, () => both("close", {}, (g) => g.close())],
  search: [6, async () => { const q = { def: R.chance(0.2) ? R.some([...Array(60)].map((_, i) => `d${i}`), 25) : null, rarity: R.chance(0.4) ? R.some(RARITIES, 2) : null, affix: R.chance(0.3) ? { k: R.pick(["str", "luck", "crit"]), v: R.int(40) } : null, max: R.chance(0.3) ? R.int(400) : null, sort: R.pick([{ buyout: 1 }, { "top.amount": -1 }, { endsAt: 1 }, { "item.affixes.v": -1 }]), skip: R.int(6) }; await both("search", q, (g) => g.search(q)); }],
  queue: [16, async () => { const p = someone(); await both("queue", p, (g) => g.queue(p)); }],
  match: [9, async () => { const r = R.pick(REGIONS); const m = await both("match", r, (g) => g.match("solo", r, 2)); if (m) live.push(m); }],
  score: [14, async () => { if (live.length) { const m = R.pick(live), a = R.pick(m.teams[0].players).id, b = R.pick(m.teams[1].players).id, s = R.chance(0.5); await both("score", [m._id, a, b], (g) => s ? g.score(m._id, a, b) : g.score(m._id, b, a)); } }],
  finish: [5, async () => { if (live.length) { const m = live.splice(R.int(live.length), 1)[0]; await both("finish", m._id, (g) => g.finish(m._id)); } }],
  top: [3, async () => { const r = R.chance(0.5) ? R.pick(REGIONS) : undefined; await both("top", r, (g) => g.top(10, r)); }],
  around: [4, async () => { const p = someone(); await both("around", p, (g) => g.around(p)); }],
  percentiles: [1, () => both("percentiles", {}, (g) => g.percentiles())], ladder: [2, async () => { const r = R.pick(REGIONS); await both("ladder", r, (g) => g.ladder(r)); }],
  found: [2, async () => { const p = someone(), t = `T${R.int(8)}`; const g = await both("found", [p, t], (g) => g.found(p, t)); if (g) guilds.push(g); }],
  join: [5, async () => { if (guilds.length) { const p = someone(), g = R.pick(guilds); await both("join", [p, g], (x) => x.join(p, g)); } }],
  leave: [2, async () => { const p = someone(); await both("leave", p, (g) => g.leave(p)); }], donate: [4, async () => { const p = someone(), n = R.int(80); await both("donate", [p, n], (g) => g.donate(p, n)); }], guildTable: [2, () => both("guildTable", {}, (g) => g.guildTable())],
  friend: [3, async () => { const a = someone(), b = someone(); await both("befriend", [a, b], (g) => g.befriend(a, b)); }], circle: [2, async () => { const p = someone(); await both("circle", p, (g) => g.circle(p)); }],
  nearby: [2, async () => { const p = [R.int(1000), R.int(1000)]; await both("nearby", p, (g) => g.nearby(p)); }],
  season: [0.4, () => both("endSeason", {}, (g) => g.endSeason())], economy: [1, () => both("economy", {}, (g) => g.economy())], popular: [1, () => both("popular", {}, (g) => g.popular())],
  find: [2, async () => { const t = R.pick(["sword dawn", "cursed -bow", "\"running tides\"", "whispering wars", "dragon", "forged flood axes"]); await both("findItems", t, (g) => g.findItems(t)); }],
};
const total = Object.values(acts).reduce((s, [w]) => s + w, 0), t0 = Date.now();
for (let i = 0; i < steps; i++) { let x = R.next() * total; for (const [w, f] of Object.values(acts)) if ((x -= w) < 0) { await f(); break; } const d = R.int(90000); for (const { g } of sides) g.clock += d; }
const n = await sameState(sides[0].db, sides[1].db, (k, a, b) => diff.add(k, "", a, b));
for (const [i, { db }] of sides.entries()) { const bad = await audit(db); if (bad.length) console.log("BROKEN RULES on", ["MongoDB", "KalkiDB"][i], show(bad)); }
// every change of the life above, as a change stream tells it
const events = await Promise.all(sides.map(async ({ db, from }) => { const s = db.watch([], { startAtOperationTime: from, showExpandedEvents: true, fullDocumentBeforeChange: "whenAvailable", fullDocument: "whenAvailable" }); const out = []; let idle = 0; for (;;) { const e = await s.tryNext(); if (!e) { if (++idle > 2) break; continue; } idle = 0; delete e._id; delete e.clusterTime; delete e.wallTime; delete e.collectionUUID; delete e.lsid; delete e.txnNumber; if (e.operationType !== "modify") out.push(e); } await s.close();
  // random names and ids aside, and the events of each document together: which of several documents a $merge writes first is open
  const of = new Map(); for (const e of out) { const k = show([e.ns?.coll?.replace(/^tmp.agg_out.*/, "tmp"), e.documentKey]); of.set(k, [...(of.get(k) || []), JSON.parse(show(e).replace(/tmp\.agg_out\.[-0-9a-f]+/g, "tmp.agg_out").replace(/"base64":"[^"]{24}","subType":"04"/g, '"uuid"'.concat(":1")))]); }
  return [...of.keys()].sort().flatMap((k) => of.get(k)); }));
if (events[0].length !== events[1].length) diff.add("number of events", "", events[0].length, events[1].length);
for (let i = 0; i < Math.min(events[0].length, events[1].length); i++) if (show(events[0][i]) !== show(events[1][i])) { const [a, b] = [events[0][i], events[1][i]]; diff.add(`event ${a.operationType}${loose(a) === loose(b) ? " (order of fields)" : ""}`, a.ns, a, b); if (a.operationType !== b.operationType) break; }
console.log(`seed ${seed}: ${same} answers the same, ${n} documents and ${events[0].length} events compared, ${diff.count} differences, ${Date.now() - t0} ms`);
if (process.env.V) console.log(counts, errors); diff.print(); process.exit(diff.count ? 1 : 0);
