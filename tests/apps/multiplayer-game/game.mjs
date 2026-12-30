// The backend of an online role-playing game. It does not know which server it talks to. Ids and the clock come from outside,
// so that the same steps give the same documents on two servers.
import { Long, Int32, Binary, Double } from "./lib.mjs";

export const REGIONS = ["eu", "us", "asia"], SLOTS = ["head", "chest", "hands", "legs", "weapon", "ring"], RARITIES = ["common", "uncommon", "rare", "epic", "legendary"];
const AFFIXES = ["str", "dex", "int", "crit", "haste", "armor", "luck"];
const MIN = 60_000, DAY = 86_400_000;
export class Refused extends Error { constructor(why) { super(why); this.name = "Refused"; } }
const need = (ok, why) => { if (!ok) throw new Refused(why); return ok; };

export async function setup(db, { validate = true } = {}) {
  await db.createCollection("players", validate ? { validator: { $jsonSchema: { bsonType: "object", required: ["name", "region", "gold", "mmr"], properties: {
    gold: { bsonType: ["long", "int"], minimum: 0, title: "Gold", description: "never below zero" }, gems: { bsonType: "int", minimum: 0 }, level: { bsonType: "int", minimum: 1, maximum: 100 }, region: { enum: REGIONS },
    buffs: { bsonType: "array", maxItems: 12, items: { bsonType: "object", required: ["kind", "until"], properties: { stacks: { bsonType: "int", minimum: 1, maximum: 5 } } } } } } } } : {});
  await db.createCollection("inventories");
  await db.createCollection("auctions");
  await db.createCollection("combat", { capped: true, size: 2_000_000, max: 5000 });
  await db.createCollection("standings", { clusteredIndex: { key: { _id: 1 }, unique: true } });
  for (const c of ["items", "trades", "tickets", "matches", "guilds", "seasons", "ledger", "sessions", "loot", "drops", "itemDefs", "rewards", "events"]) await db.createCollection(c);
  await db.collection("players").createIndexes([
    { key: { name: 1 }, unique: true, collation: { locale: "en", strength: 2 }, name: "name_ci" },
    { key: { region: 1, "mmr.solo.r": -1, _id: 1 } }, { key: { "mmr.solo.r": -1 } }, { key: { level: -1, xp: -1 } },
    { key: { guild: 1 }, partialFilterExpression: { guild: { $exists: true } } },
    { key: { "friends.id": 1 } }, { key: { "pos.at": "2d", "pos.map": 1 }, min: 0, max: 1000, name: "map" }, { key: { "quests.id": 1, "quests.state": 1 } }]);
  await db.collection("inventories").createIndexes([{ key: { "bags.items.uid": 1 }, unique: true, sparse: true }, { key: { "bags.items.def": 1, "bags.items.rarity": 1 } }, { key: { "bags.items.sockets.gem.runes.r": 1 } }]);
  await db.collection("items").createIndexes([{ key: { owner: 1, where: 1 } }]);
  await db.collection("auctions").createIndexes([{ key: { status: 1, endsAt: 1 } }, { key: { status: 1, "item.def": 1, buyout: 1 } }, { key: { "item.uid": 1 }, unique: true, partialFilterExpression: { status: "open" }, name: "one_open" }, { key: { seller: 1, status: 1 } }, { key: { "item.affixes.k": 1, "item.affixes.v": -1 } }, { key: { "bids.by": 1 } }]);
  await db.collection("itemDefs").createIndexes([{ key: { name: "text", lore: "text", tags: "text" }, weights: { name: 10, tags: 5 }, name: "words" }, { key: { "attr.$**": 1 } }]);
  await db.collection("tickets").createIndexes([{ key: { mode: 1, region: 1, state: 1, mmr: 1 } }, { key: { player: 1 }, unique: true, partialFilterExpression: { state: "waiting" }, name: "one_waiting" }, { key: { expires: 1 }, expireAfterSeconds: 0 }]);
  await db.collection("matches").createIndexes([{ key: { "teams.players.id": 1, endedAt: -1 } }, { key: { season: 1, mode: 1 } }]);
  await db.collection("guilds").createIndexes([{ key: { tag: 1 }, unique: true }, { key: { "members.id": 1 }, unique: true }, { key: { score: -1 } }]);
  await db.collection("standings").createIndexes([{ key: { season: 1, points: -1, reachedAt: 1 } }, { key: { season: 1, tier: 1, points: -1 } }]);
  await db.collection("ledger").createIndexes([{ key: { player: 1, at: -1 } }, { key: { ref: 1, player: 1, why: 1 }, unique: true }]);
  await db.collection("trades").createIndexes([{ key: { a: 1, state: 1 } }, { key: { b: 1, state: 1 } }]);
  await db.collection("rewards").createIndex({ player: 1, season: 1 }, { unique: true });
  await db.collection("sessions").createIndex({ seen: 1 }, { expireAfterSeconds: 3600 });
  await db.createCollection("ladder", { viewOn: "players", pipeline: [{ $match: { "mmr.solo.games": { $gt: 0 } } }, { $setWindowFields: { partitionBy: "$region", sortBy: { "mmr.solo.r": -1 }, output: { rank: { $rank: {} }, dense: { $denseRank: {} } } } }, { $project: { name: 1, region: 1, rating: "$mmr.solo.r", rank: 1, dense: 1 } }] });
}

export class Game {
  constructor(client, db, rng, now = 1_900_000_000_000) { this.client = client; this.db = db; this.r = rng; this.clock = now; this.seq = 0; this.tag = ""; this.season = 1; }
  c(n) { return this.db.collection(n); }
  now() { return new Date(this.clock); }
  id(p) { return `${p}${this.tag}${(++this.seq).toString(36)}`; }
  tx(work) { return this.client.withSession((s) => s.withTransaction(() => work(s), { readConcern: { level: "snapshot" }, writeConcern: { w: "majority" } })); }

  // ---- catalogue
  async catalogue(n = 60) {
    const words = ["sword", "axe", "bow", "staff", "helm", "plate", "glove", "boot", "ring", "amulet"], of = ["dawn", "ruin", "storms", "the fox", "embers", "running tides", "the forgotten king"];
    const defs = [...Array(n)].map((_, i) => ({ _id: `d${i}`, name: `${this.r.pick(["Ancient", "Broken", "Gilded", "Cursed", "Runed"])} ${words[i % 10]} of ${this.r.pick(of)}`, lore: `Forged ${this.r.pick(["in", "before", "after"])} the ${this.r.pick(["war", "flood", "long night"])}, it ${this.r.pick(["sings", "burns", "whispers"])} when enemies are near`, tags: this.r.some(["melee", "ranged", "magic", "light", "heavy", "quest"], 2), slot: SLOTS[i % 6], stack: i % 7 === 0 ? 99 : 1, attr: { power: this.r.int(100), ...(i % 3 ? { element: this.r.pick(["fire", "ice", "void"]) } : {}), ...(i % 5 ? {} : { set: { name: this.r.pick(["Dragon", "Wolf"]), piece: i % 6 } }) } }));
    await this.c("itemDefs").insertMany(defs);
    await this.c("loot").insertMany([...Array(12)].map((_, i) => ({ _id: `boss${i}`, rolls: this.r.range(1, 3), pity: { rarity: "legendary", after: 20 }, table: [...Array(this.r.range(4, 10))].map(() => ({ def: `d${this.r.int(n)}`, w: this.r.chance(0.3) ? this.r.next() * 5 : this.r.range(1, 100), min: 1, max: this.r.range(1, 4), rarity: this.r.pick(RARITIES), ...(this.r.chance(0.3) ? { when: { level: this.r.range(5, 40) } } : {}) })), nested: i ? [{ table: `boss${this.r.int(i)}`, p: 0.25 }] : [] })));
    await this.c("seasons").insertOne({ _id: 1, from: this.now(), state: "running", tiers: [{ n: "bronze", at: 0 }, { n: "silver", at: 1000 }, { n: "gold", at: 1500 }, { n: "diamond", at: 2000 }] });
  }
  item(def, rarity) {
    return { uid: this.id("i"), def: def ?? `d${this.r.int(60)}`, qty: 1, rarity: rarity ?? this.r.pick(RARITIES), dur: { cur: 100, max: 100 }, affixes: this.r.some(AFFIXES, this.r.int(4)).map((k) => ({ k, v: this.r.chance(0.2) ? new Double(this.r.int(40) / 4) : this.r.range(1, 50) })), sockets: [...Array(this.r.int(3))].map(() => this.r.chance(0.5) ? { gem: null } : { gem: { def: `g${this.r.int(9)}`, lvl: this.r.range(1, 5), runes: [...Array(this.r.int(4))].map(() => ({ r: this.r.pick(["ka", "lo", "mi", "ne"]), p: this.r.range(1, 9) })) } }), bound: this.r.chance(0.15) };
  }
  async register(name, region = this.r.pick(REGIONS)) {
    const _id = this.id("p"), items = [...Array(this.r.range(4, 14))].map(() => this.item()), r = 1000 + this.r.int(12) * 50;
    const player = { _id, name, region, level: 1, xp: Long.fromNumber(0), gold: Long.fromNumber(1000), gems: 5, mmr: { solo: { r, rd: new Double(350), games: 0, streak: 0 }, team: { r: 1200, rd: new Double(350), games: 0, streak: 0 } }, pos: { map: "town", at: [this.r.int(1000), this.r.int(1000)] }, hp: { cur: 100, max: 100 }, buffs: [], quests: [], friends: [], badges: new Binary(Buffer.alloc(8)), flags: 0, loadouts: [{ name: "main", slots: {} }], created: this.now(), saves: 0 };
    await this.tx(async (session) => {
      await this.c("players").insertOne(player, { session });
      await this.c("inventories").insertOne({ _id, cap: 200, bags: [{ id: "main", items: items.slice(0, 8) }, { id: "craft", items: items.slice(8) }, { id: "stash", items: [] }], currencies: { honor: 0, dust: 0 }, log: [] }, { session });
      await this.c("items").insertMany(items.map((i) => ({ _id: i.uid, def: i.def, owner: _id, where: "bag", made: this.now(), n: 0 })), { session });
      await this.c("ledger").insertOne({ player: _id, ref: `welcome:${_id}`, why: "welcome", gold: 1000, at: this.now(), _id: this.id("l") }, { session });
    });
    return player;
  }

  // ---- the small saves that a game server sends all the time
  save(p, d) {
    return this.c("players").updateOne({ _id: p }, { $set: { "pos.at": [d.x, d.y], ...(d.map ? { "pos.map": d.map } : {}), "hp.cur": d.hp, seen: this.now() }, $inc: { saves: 1, xp: Long.fromNumber(d.xp || 0) }, $max: { "best.combo": d.combo ?? 0 }, ...(d.badge !== undefined ? { $bit: { flags: { or: new Int32(1 << d.badge) } } } : {}) });
  }
  heartbeat(p) { return this.c("sessions").updateOne({ _id: p }, { $set: { seen: new Date(this.clock + 3e8) }, $inc: { beats: 1 }, $setOnInsert: { shard: this.r.int(8) } }, { upsert: true }); }
  /** Level from experience, in one step on the server. */
  async levelUp(p) {
    return this.c("players").findOneAndUpdate({ _id: p }, [
      { $set: { lv: { $min: [100, { $toInt: { $floor: { $add: [1, { $sqrt: { $divide: ["$xp", 50] } }] } } }] } } },
      { $set: { gained: { $subtract: ["$lv", "$level"] }, level: "$lv", "hp.max": { $add: [100, { $multiply: ["$lv", 10] }] }, talents: { $ifNull: ["$talents", []] } } },
      { $set: { talents: { $concatArrays: ["$talents", { $map: { input: { $range: [{ $subtract: ["$lv", "$gained"] }, "$lv"] }, as: "l", in: { at: { $add: ["$$l", 1] }, spent: false } } }] }, "hp.cur": { $cond: [{ $gt: ["$gained", 0] }, "$hp.max", "$hp.cur"] } } }, { $unset: ["lv", "gained"] }], { returnDocument: "after", projection: { level: 1, hp: 1, talents: { $slice: -3 } } });
  }
  async buff(p, kind, minutes) {
    const until = new Date(this.clock + minutes * MIN);
    const r = await this.c("players").updateOne({ _id: p, "buffs.kind": kind }, { $max: { "buffs.$.until": until }, $inc: { "buffs.$.stacks": 1 } });
    if (!r.matchedCount) return this.c("players").updateOne({ _id: p }, { $push: { buffs: { $each: [{ kind, until, stacks: 1 }], $sort: { until: 1, kind: 1 }, $slice: -14 } } });
    return r;
  }
  expireBuffs() { return this.c("players").updateMany({ "buffs.until": { $lte: this.now() } }, { $pull: { buffs: { until: { $lte: this.now() } } } }); }

  // ---- quests
  async quest(p, id, steps) { return this.c("players").updateOne({ _id: p, quests: { $not: { $elemMatch: { id, state: { $ne: "done" } } } } }, { $push: { quests: { id, state: "open", steps: steps.map((n, i) => ({ i, need: n, have: 0 })), started: this.now() } } }); }
  async progress(p, id, step, by) {
    const a = await this.c("players").updateOne({ _id: p, quests: { $elemMatch: { id, state: "open" } } }, { $inc: { "quests.$[q].steps.$[s].have": by } }, { arrayFilters: [{ "q.id": id, "q.state": "open" }, { "s.i": step, "s.have": { $lt: 10 } }] });
    const b = await this.c("players").findOneAndUpdate({ _id: p }, [{ $set: { quests: { $map: { input: "$quests", as: "q", in: { $cond: [{ $and: [{ $eq: ["$$q.id", id] }, { $eq: ["$$q.state", "open"] }, { $allElementsTrue: [{ $map: { input: "$$q.steps", as: "s", in: { $gte: ["$$s.have", "$$s.need"] } } }] }] }, { $mergeObjects: ["$$q", { state: "ready", at: this.now() }] }, "$$q"] } } } } }], { returnDocument: "after", projection: { quests: { $elemMatch: { id } } } });
    return [a, b];
  }
  async claim(p, id, gold) {
    return this.tx(async (session) => {
      const r = await this.c("players").findOneAndUpdate({ _id: p, quests: { $elemMatch: { id, state: "ready" } } }, { $set: { "quests.$.state": "done" }, $inc: { gold: Long.fromNumber(gold), xp: Long.fromNumber(gold * 3) } }, { session, projection: { gold: 1, "quests.$": 1 } });
      need(r, "not ready");
      await this.c("ledger").insertOne({ _id: this.id("l"), player: p, ref: `quest:${id}`, why: "quest", gold, at: this.now() }, { session }); return r;
    });
  }

  // ---- inventory
  move(p, uid, to) {
    return this.c("inventories").updateOne({ _id: p, "bags.items.uid": uid, "bags.id": to }, [
      { $set: { moving: { $first: { $filter: { input: { $reduce: { input: "$bags.items", initialValue: [], in: { $concatArrays: ["$$value", "$$this"] } } }, cond: { $eq: ["$$this.uid", uid] } } } } } },
      { $set: { bags: { $map: { input: "$bags", as: "b", in: { $mergeObjects: ["$$b", { items: { $concatArrays: [{ $filter: { input: "$$b.items", cond: { $ne: ["$$this.uid", uid] } } }, { $cond: [{ $eq: ["$$b.id", to] }, ["$moving"], []] }] } }] } } } } }, { $unset: "moving" }]);
  }
  wear(p, slot, by) { return this.c("inventories").updateMany({ _id: p }, { $inc: { "bags.$[].items.$[i].dur.cur": -by }, $push: { log: { $each: [{ t: "wear", at: this.now(), by }], $slice: -20 } } }, { arrayFilters: [{ "i.dur.cur": { $gte: by }, "i.rarity": { $in: ["common", "rare", "legendary"] } }] }); }
  socket(p, uid, n, gem) { return this.c("inventories").updateOne({ _id: p, "bags.items.uid": uid }, { $set: { [`bags.$[].items.$[i].sockets.$[s].gem`]: gem }, $inc: { "currencies.dust": 1 } }, { arrayFilters: [{ "i.uid": uid }, { "s.gem": null }] }); }
  upgradeRunes(p, rune) { return this.c("inventories").findOneAndUpdate({ _id: p }, { $mul: { "bags.$[].items.$[].sockets.$[s].gem.runes.$[r].p": 2 }, $inc: { "currencies.dust": 1 } }, { arrayFilters: [{ "s.gem.runes": { $exists: true } }, { "r.r": rune, "r.p": { $lt: 100 } }], returnDocument: "after", projection: { "bags.items.sockets.gem.runes": 1 } }); }
  reroll(p, uid, k, v) { return this.c("inventories").updateOne({ _id: p }, { $set: { "bags.$[].items.$[i].affixes.$[a].v": v }, $addToSet: { "bags.$[].items.$[i].history": { k, v } } }, { arrayFilters: [{ "i.uid": uid }, { "a.k": k }] }); }
  sortBag(p, n) { return this.c("inventories").updateOne({ _id: p }, { $push: { [`bags.${n}.items`]: { $each: [], $sort: { rarity: 1, "dur.cur": -1, uid: 1 } } } }); }
  async salvage(p, rarity) {
    return this.tx(async (session) => {
      const inv = await this.c("inventories").findOneAndUpdate({ _id: p }, { $pull: { "bags.$[b].items": { rarity, bound: false, "dur.cur": { $lt: 100 } } }, $inc: { "currencies.dust": 5 } }, { arrayFilters: [{ "b.id": { $ne: "stash" } }], session, returnDocument: "before" });
      const gone = inv.bags.filter((b) => b.id !== "stash").flatMap((b) => b.items).filter((i) => i.rarity === rarity && !i.bound && i.dur.cur < 100).map((i) => i.uid);
      const d = await this.c("items").deleteMany({ _id: { $in: gone }, owner: p }, { session }); need(d.deletedCount === gone.length, "registry differs"); return gone;
    });
  }

  // ---- loot: weights with a running total, and pity
  async kill(p, boss, luck) {
    const odds = await this.c("loot").aggregate([{ $match: { _id: boss } }, { $unwind: { path: "$table", includeArrayIndex: "i" } }, { $setWindowFields: { sortBy: { i: 1 }, output: { upto: { $sum: "$table.w", window: { documents: ["unbounded", "current"] } }, total: { $sum: "$table.w" } } } }, { $match: { $expr: { $gt: ["$upto", { $multiply: ["$total", luck] }] } } }, { $sort: { i: 1 } }, { $limit: 1 }, { $project: { _id: 0, i: 1, def: "$table.def", rarity: "$table.rarity", chance: { $round: [{ $divide: ["$table.w", "$total"] }, 6] } } }]).next();
    const count = await this.c("drops").findOneAndUpdate({ _id: `${p}:${boss}` }, [{ $set: { kills: { $add: [{ $ifNull: ["$kills", 0] }, 1] }, dry: { $cond: [{ $eq: [odds.rarity, "legendary"] }, 0, { $add: [{ $ifNull: ["$dry", 0] }, 1] }] }, last: { $slice: [{ $concatArrays: [{ $ifNull: ["$last", []] }, [odds.def]] }, -5] } } }], { upsert: true, returnDocument: "after" });
    const item = this.item(odds.def, count.dry && count.dry % 20 === 0 ? "legendary" : odds.rarity);
    await this.give(p, [item], "loot");
    return [odds, count];
  }
  give(p, items) {
    return this.tx(async (session) => {
      const r = await this.c("inventories").updateOne({ _id: p, $expr: { $lte: [{ $add: [{ $sum: { $map: { input: "$bags", in: { $size: "$$this.items" } } } }, items.length] }, "$cap"] } }, { $push: { "bags.0.items": { $each: items } } }, { session });
      need(r.modifiedCount, "bags are full");
      await this.c("items").insertMany(items.map((i) => ({ _id: i.uid, def: i.def, owner: p, where: "bag", made: this.now(), n: 0 })), { session });
    });
  }

  // ---- moving things between players: never two of one item, never gold from nothing
  async pay(session, from, to, gold, why, ref) {
    if (!gold) return;
    const a = await this.c("players").updateOne({ _id: from, gold: { $gte: gold } }, { $inc: { gold: Long.fromNumber(-gold) } }, { session }); need(a.matchedCount, "too poor");
    if (to) await this.c("players").updateOne({ _id: to }, { $inc: { gold: Long.fromNumber(gold) } }, { session });
    await this.c("ledger").insertMany([{ _id: this.id("l"), player: from, ref, why, gold: -gold, at: this.now() }, ...(to ? [{ _id: this.id("l"), player: to, ref, why: why + "-in", gold, at: this.now() }] : [])], { session });
  }
  async take(session, p, uid, where) {
    const reg = await this.c("items").updateOne({ _id: uid, owner: p, where: "bag" }, { $set: { where }, $inc: { n: 1 } }, { session }); need(reg.matchedCount, "not yours");
    const before = await this.c("inventories").findOneAndUpdate({ _id: p, "bags.items": { $elemMatch: { uid, bound: false } } }, { $pull: { "bags.$[].items": { uid } } }, { session, returnDocument: "before", projection: { bags: 1 } }); need(before, "bound");
    return before.bags.flatMap((b) => b.items).find((i) => i.uid === uid);
  }
  async put(session, p, item) {
    const reg = await this.c("items").updateOne({ _id: item.uid }, { $set: { owner: p, where: "bag" }, $inc: { n: 1 } }, { session }); need(reg.matchedCount, "unknown item");
    const r = await this.c("inventories").updateOne({ _id: p, "bags.id": "main" }, { $push: { "bags.$.items": item } }, { session }); need(r.matchedCount, "no bag");
  }
  async offer(a, b, give, want, gold) { const t = { _id: this.id("t"), a, b, give, want, gold, state: "open", at: this.now() }; await this.c("trades").insertOne(t); return t; }
  async accept(id) {
    return this.tx(async (session) => {
      const t = await this.c("trades").findOneAndUpdate({ _id: id, state: "open" }, { $set: { state: "done", done: this.now() } }, { session }); need(t, "gone");
      const x = [], y = []; for (const u of t.give) x.push(await this.take(session, t.a, u, "trade")); for (const u of t.want) y.push(await this.take(session, t.b, u, "trade"));
      for (const i of x) await this.put(session, t.b, i); for (const i of y) await this.put(session, t.a, i);
      await this.pay(session, t.b, t.a, t.gold, "trade", `trade:${id}`); return [x.length, y.length];
    });
  }
  async sell(p, uid, min, buyout, minutes) {
    const _id = this.id("a");
    return this.tx(async (session) => { const item = await this.take(session, p, uid, "auction"); await this.pay(session, p, null, Math.ceil(min * 0.05), "fee", `fee:${_id}`); const a = { _id, seller: p, item, min, buyout, status: "open", bids: [], endsAt: new Date(this.clock + minutes * MIN), listed: this.now() }; await this.c("auctions").insertOne(a, { session }); return a; });
  }
  async bid(p, id, amount) {
    return this.tx(async (session) => {
      const a = await this.c("auctions").findOneAndUpdate({ _id: id, status: "open", seller: { $ne: p }, endsAt: { $gt: this.now() }, min: { $lte: amount }, $or: [{ top: { $exists: false } }, { "top.amount": { $lt: amount } }] }, [{ $set: { bids: { $slice: [{ $concatArrays: [[{ by: p, amount, at: this.now() }], "$bids"] }, 8] }, top: { by: p, amount }, endsAt: { $max: ["$endsAt", { $dateAdd: { startDate: this.now(), unit: "minute", amount: 2 } }] }, n: { $add: [{ $ifNull: ["$n", 0] }, 1] } } }], { session, returnDocument: "before" }); need(a, "outbid or over");
      const ref = `bid:${id}:${(a.n || 0) + 1}`;
      if (a.top) await this.refund(session, a.top, ref);
      await this.pay(session, p, null, amount, "bid", ref); return a.top;
    });
  }
  async refund(session, top, ref) { await this.c("players").updateOne({ _id: top.by }, { $inc: { gold: Long.fromNumber(top.amount) } }, { session }); await this.c("ledger").insertOne({ _id: this.id("l"), player: top.by, ref, why: "refund", gold: top.amount, at: this.now() }, { session }); }
  async buyout(p, id) {
    return this.tx(async (session) => {
      const a = await this.c("auctions").findOneAndUpdate({ _id: id, status: "open", seller: { $ne: p }, buyout: { $gt: 0 } }, { $set: { status: "sold", to: p, price: null }, $currentDate: {} }, { session, returnDocument: "before" }); need(a, "over");
      if (a.top) await this.refund(session, a.top, `buyout:${id}`);
      await this.pay(session, p, a.seller, a.buyout, "buyout", `buy:${id}`); await this.put(session, p, a.item); return a.buyout;
    });
  }
  async close() {
    const out = [];
    for (;;) {
      const done = await this.tx(async (session) => {
        const a = await this.c("auctions").findOneAndUpdate({ status: "open", endsAt: { $lte: this.now() } }, [{ $set: { status: { $cond: ["$top", "sold", "expired"] }, to: { $ifNull: ["$top.by", "$$REMOVE"] }, closed: this.now() } }], { session, sort: { endsAt: 1, _id: 1 }, returnDocument: "after" }); if (!a) return null;
        await this.put(session, a.top ? a.top.by : a.seller, a.item);
        if (a.top) { await this.c("players").updateOne({ _id: a.seller }, { $inc: { gold: Long.fromNumber(a.top.amount) } }, { session }); await this.c("ledger").insertOne({ _id: this.id("l"), player: a.seller, ref: `sold:${a._id}`, why: "sold", gold: a.top.amount, at: this.now() }, { session }); }
        return [a._id, a.status];
      }); if (!done) return out; out.push(done);
    }
  }
  search({ def, rarity, affix, max, sort, skip, stats }) {
    return this.c("auctions").aggregate([{ $match: { status: "open", ...(def ? { "item.def": { $in: def } } : {}), ...(rarity ? { "item.rarity": { $in: rarity } } : {}), ...(affix ? { "item.affixes": { $elemMatch: { k: affix.k, v: { $gte: affix.v } } } } : {}), ...(max ? { buyout: { $lte: max } } : {}) } },
      { $facet: { page: [{ $sort: { ...sort, _id: 1 } }, { $skip: skip || 0 }, { $limit: 10 }, { $lookup: { from: "itemDefs", localField: "item.def", foreignField: "_id", as: "d", pipeline: [{ $project: { name: 1, "attr.element": 1 } }] } }, { $set: { d: { $first: "$d" }, power: { $sum: "$item.affixes.v" } } }], byRarity: [{ $sortByCount: "$item.rarity" }, { $sort: { count: -1, _id: 1 } }], prices: [{ $bucketAuto: { groupBy: "$buyout", buckets: 4, output: { n: { $sum: 1 }, min: { $min: "$min" }, uids: { $minN: { n: 2, input: "$_id" } } } } }], total: [{ $count: "n" }] } }]).toArray();
  }

  // ---- matchmaking
  async queue(p, mode = "solo") {
    const pl = need(await this.c("players").findOne({ _id: p }, { projection: { region: 1, mmr: 1 } }), "nobody");
    const t = { _id: this.id("q"), player: p, mode, region: pl.region, mmr: pl.mmr[mode].r, state: "waiting", since: this.now(), expires: new Date(this.clock + 3e9) }; await this.c("tickets").insertOne(t); return t;
  }
  /** Takes the oldest ticket and those nearest to it, in a window that grows as people wait. */
  async match(mode, region, size) {
    return this.tx(async (session) => {
      const first = await this.c("tickets").findOne({ mode, region, state: "waiting" }, { session, sort: { since: 1, _id: 1 } }); if (!first) return null;
      const w = 50 + (this.clock - first.since) / 1000;
      const near = await this.c("tickets").aggregate([{ $match: { mode, region, state: "waiting", mmr: { $gte: first.mmr - w, $lte: first.mmr + w }, _id: { $ne: first._id } } }, { $set: { off: { $abs: { $subtract: ["$mmr", first.mmr] } } } }, { $sort: { off: 1, since: 1, _id: 1 } }, { $limit: size * 2 - 1 }], { session }).toArray();
      if (near.length < size * 2 - 1) return null;
      const all = [first, ...near].sort((a, b) => b.mmr - a.mmr || (a._id < b._id ? -1 : 1)), teams = [[], []]; all.forEach((t, i) => teams[(i % 4 === 1 || i % 4 === 2) ? 1 : 0].push({ id: t.player, mmr: t.mmr, k: 0, d: 0, a: 0 }));
      const _id = this.id("m"), r = await this.c("tickets").updateMany({ _id: { $in: all.map((t) => t._id) }, state: "waiting" }, { $set: { state: "matched", match: _id } }, { session }); need(r.modifiedCount === all.length, "taken");
      const m = { _id, mode, region, season: this.season, state: "live", teams: teams.map((players, i) => ({ side: "AB"[i], players, score: 0 })), startedAt: this.now(), rounds: [] }; await this.c("matches").insertOne(m, { session }); return m;
    });
  }
  score(m, killer, victim) { return this.c("matches").bulkWrite([{ updateOne: { filter: { _id: m }, update: { $inc: { "teams.$[].players.$[k].k": 1, "teams.$[].players.$[v].d": 1 } }, arrayFilters: [{ "k.id": killer }, { "v.id": victim }] } }, { updateOne: { filter: { _id: m, "teams.players.id": killer }, update: { $inc: { "teams.$.score": 1 } } } }, { updateOne: { filter: { _id: m }, update: { $push: { rounds: { $each: [[killer, victim]], $slice: -10 } } } } }]); }
  async finish(m, mode = "solo") {
    return this.tx(async (session) => {
      const x = await this.c("matches").findOneAndUpdate({ _id: m, state: "live" }, [{ $set: { state: "over", endedAt: this.now(), winner: { $let: { vars: { s: "$teams.score" }, in: { $switch: { branches: [{ case: { $gt: [{ $first: "$$s" }, { $last: "$$s" }] }, then: "A" }, { case: { $lt: [{ $first: "$$s" }, { $last: "$$s" }] }, then: "B" }], default: null } } } }, mvp: { $first: { $sortArray: { input: { $reduce: { input: "$teams.players", initialValue: [], in: { $concatArrays: ["$$value", "$$this"] } } }, sortBy: { k: -1, d: 1, id: 1 } } } } } }], { session, returnDocument: "after" }); need(x, "over already");
      const avg = x.teams.map((t) => t.players.reduce((s, p) => s + p.mmr, 0) / t.players.length), ops = [], pts = [];
      x.teams.forEach((t, i) => { const e = 1 / (1 + 10 ** ((avg[1 - i] - avg[i]) / 400)), s = x.winner === null ? 0.5 : x.winner === t.side ? 1 : 0, d = Math.round(32 * (s - e)); for (const p of t.players) {
        ops.push({ updateOne: { filter: { _id: p.id }, update: { $inc: { [`mmr.${mode}.r`]: d, [`mmr.${mode}.games`]: 1, gold: Long.fromNumber(s === 1 ? 50 : 10), xp: Long.fromNumber(100 + p.k * 10) }, $mul: { [`mmr.${mode}.rd`]: 0.97 }, ...(s === 1 ? {} : { $set: { [`mmr.${mode}.streak`]: 0 } }) } } });
        if (s === 1) ops.push({ updateOne: { filter: { _id: p.id }, update: { $inc: { [`mmr.${mode}.streak`]: 1 } } } });
        pts.push({ updateOne: { filter: { _id: `${this.season}:${p.id}` }, update: { $inc: { points: s === 1 ? 25 : s ? 10 : 5, games: 1 }, $set: { reachedAt: this.now() }, $setOnInsert: { season: this.season, player: p.id, region: x.region, tier: "bronze" } }, upsert: true } }); } });
      const a = await this.c("players").bulkWrite(ops, { session }), b = await this.c("standings").bulkWrite(pts, { session, ordered: false });
      await this.c("ledger").insertMany(x.teams.flatMap((t) => t.players.map((p) => ({ _id: this.id("l"), player: p.id, ref: `match:${m}`, why: "match", gold: x.winner === t.side ? 50 : 10, at: this.now() }))), { session });
      return [x.winner, x.mvp, a.modifiedCount, b.upsertedCount, b.modifiedCount];
    });
  }

  // ---- leaderboards
  top(n, region) { return this.c("standings").aggregate([{ $match: { season: this.season, ...(region ? { region } : {}) } }, { $setWindowFields: { sortBy: { points: -1 }, output: { rank: { $rank: {} }, dense: { $denseRank: {} } } } }, { $set: { order: { p: { $multiply: ["$points", -1] }, t: "$reachedAt", i: "$_id" } } }, { $setWindowFields: { sortBy: { order: 1 }, output: { place: { $documentNumber: {} }, ahead: { $shift: { output: "$points", by: -1 } } } } }, { $set: { gap: { $subtract: ["$ahead", "$points"] } } }, { $sort: { place: 1 } }, { $limit: n }, { $lookup: { from: "players", localField: "player", foreignField: "_id", as: "p", pipeline: [{ $project: { name: 1, guild: 1, _id: 0 } }] } }, { $replaceWith: { $mergeObjects: [{ $first: "$p" }, "$$ROOT"] } }, { $unset: ["p", "order"] }]).toArray(); }
  async around(p, n = 3) {
    const me = await this.c("standings").findOne({ _id: `${this.season}:${p}` }); if (!me) return null;
    const S = this.c("standings"), season = this.season;
    const rank = await S.countDocuments({ season, points: { $gt: me.points } }) + 1;
    const up = await S.find({ season, $or: [{ points: { $gt: me.points } }, { points: me.points, reachedAt: { $lt: me.reachedAt } }, { points: me.points, reachedAt: me.reachedAt, _id: { $lt: me._id } }] }).sort({ points: 1, reachedAt: -1, _id: -1 }).limit(n).toArray();
    const down = await S.find({ season, $or: [{ points: { $lt: me.points } }, { points: me.points, reachedAt: { $gt: me.reachedAt } }, { points: me.points, reachedAt: me.reachedAt, _id: { $gt: me._id } }] }).sort({ points: -1, reachedAt: 1, _id: 1 }).limit(n).toArray();
    return { rank, up, me, down };
  }
  percentiles() { return this.c("players").aggregate([{ $match: { "mmr.solo.games": { $gt: 0 } } }, { $group: { _id: "$region", n: { $count: {} }, avg: { $avg: "$mmr.solo.r" }, best: { $topN: { n: 3, sortBy: { "mmr.solo.r": -1, _id: 1 }, output: ["$_id", "$mmr.solo.r"] } }, med: { $median: { input: "$mmr.solo.r", method: "approximate" } }, games: { $sum: "$mmr.solo.games" } } }, { $sort: { _id: 1 } }]).toArray(); }
  ladder(region) { return this.c("ladder").find({ region, rank: { $lte: 10 } }).sort({ rank: 1, _id: 1 }).toArray(); }

  // ---- guilds
  async found(p, tag) { return this.tx(async (session) => { const _id = this.id("g"); await this.pay(session, p, null, 200, "guild", `guild:${_id}`); await this.c("guilds").insertOne({ _id, tag, members: [{ id: p, role: "leader", contrib: 0 }], bank: { gold: Long.fromNumber(0), tabs: [] }, score: 0, news: [] }, { session }); const r = await this.c("players").updateOne({ _id: p, guild: { $exists: false } }, { $set: { guild: _id } }, { session }); need(r.matchedCount, "has a guild"); return _id; }); }
  async join(p, g) { return this.tx(async (session) => { const r = await this.c("players").updateOne({ _id: p, guild: { $exists: false } }, { $set: { guild: g } }, { session }); need(r.matchedCount, "has a guild"); const x = await this.c("guilds").updateOne({ _id: g, "members.7": { $exists: false } }, { $push: { members: { id: p, role: "member", contrib: 0 }, news: { $each: [`${p} joined`], $position: 0, $slice: 5 } } }, { session }); need(x.matchedCount, "full"); }); }
  async leave(p) { return this.tx(async (session) => { const x = await this.c("players").findOneAndUpdate({ _id: p, guild: { $exists: true } }, { $unset: { guild: "" } }, { session, projection: { guild: 1 } }); need(x, "no guild"); const g = await this.c("guilds").findOneAndUpdate({ _id: x.guild }, { $pull: { members: { id: p } } }, { session, returnDocument: "after" }); if (!g.members.length) await this.c("guilds").deleteOne({ _id: g._id, members: [] }, { session }); else if (!g.members.some((m) => m.role === "leader")) await this.c("guilds").updateOne({ _id: g._id }, [{ $set: { members: { $sortArray: { input: "$members", sortBy: { contrib: -1, id: 1 } } } } }, { $set: { members: { $concatArrays: [[{ $mergeObjects: [{ $first: "$members" }, { role: "leader" }] }], { $slice: ["$members", 1, 100] }] } } }], { session }); return g.members.length; }); }
  async donate(p, gold) { return this.tx(async (session) => { const g = await this.c("guilds").findOneAndUpdate({ "members.id": p }, { $inc: { "bank.gold": Long.fromNumber(gold), score: gold, "members.$.contrib": gold } }, { session, projection: { "members.$": 1, bank: 1 } }); need(g, "no guild"); await this.pay(session, p, null, gold, "donate", this.id("d")); return g; }); }
  guildTable() { return this.c("guilds").aggregate([{ $lookup: { from: "players", localField: "members.id", foreignField: "_id", as: "m" } }, { $project: { tag: 1, size: { $size: "$members" }, mmr: { $avg: "$m.mmr.solo.r" }, top: { $first: { $sortArray: { input: "$m.name", sortBy: 1 } } }, share: { $map: { input: { $sortArray: { input: "$members", sortBy: { contrib: -1, id: 1 } } }, in: { id: "$$this.id", pct: { $cond: [{ $gt: ["$score", 0] }, { $round: [{ $multiply: [100, { $divide: ["$$this.contrib", "$score"] }] }, 1] }, 0] } } } }, score: 1 } }, { $setWindowFields: { sortBy: { score: -1 }, output: { rank: { $rank: {} } } } }, { $sort: { rank: 1, _id: 1 } }]).toArray(); }

  // ---- friends
  befriend(a, b) { return this.c("players").bulkWrite([[a, b], [b, a]].map(([x, y]) => ({ updateOne: { filter: { _id: x, "friends.id": { $ne: y } }, update: { $push: { friends: { id: y, since: this.now() } } } } }))); }
  circle(p) { return this.c("players").aggregate([{ $match: { _id: p } }, { $graphLookup: { from: "players", startWith: "$friends.id", connectFromField: "friends.id", connectToField: "_id", as: "net", maxDepth: 2, depthField: "d", restrictSearchWithMatch: { level: { $lte: 60 } } } }, { $unwind: "$net" }, { $group: { _id: "$net.d", who: { $addToSet: "$net._id" }, best: { $max: "$net.mmr.solo.r" } } }, { $set: { who: { $sortArray: { input: "$who", sortBy: 1 } } } }, { $sort: { _id: 1 } }]).toArray(); }
  nearby(p) { return this.c("players").aggregate([{ $geoNear: { near: p, key: "pos.at", distanceField: "far", maxDistance: 300, query: { "pos.map": "town" } } }, { $sort: { far: 1, _id: 1 } }, { $limit: 8 }, { $project: { far: 1 } }]).toArray(); }

  // ---- the end of a season: tiers, rewards, soft reset
  async endSeason() {
    const season = this.season, out = [];
    out.push(await this.c("standings").aggregate([{ $match: { season } }, { $setWindowFields: { partitionBy: "$region", sortBy: { points: -1 }, output: { rank: { $rank: {} }, n: { $count: {} } } } }, { $lookup: { from: "seasons", let: { r: "$points" }, pipeline: [{ $match: { _id: season } }, { $unwind: "$tiers" }, { $match: { $expr: { $lte: ["$tiers.at", { $multiply: ["$$r", 10] }] } } }, { $sort: { "tiers.at": -1 } }, { $limit: 1 }], as: "t" } }, { $project: { tier: { $first: "$t.tiers.n" }, final: { rank: "$rank", of: "$n", pct: { $round: [{ $divide: [{ $multiply: [100, "$rank"] }, "$n"] }, 2] } } } }, { $merge: { into: "standings", on: "_id", whenMatched: "merge", whenNotMatched: "fail" } }]).toArray());
    out.push(await this.c("standings").aggregate([{ $match: { season } }, { $project: { _id: { $concat: ["rw:", "$_id"] }, player: 1, season: 1, gold: { $switch: { branches: [{ case: { $eq: ["$final.rank", 1] }, then: 1000 }, { case: { $lte: ["$final.pct", 25] }, then: 300 }], default: 50 } } } }, { $merge: { into: "rewards", on: ["player", "season"], whenMatched: [{ $set: { gold: { $max: ["$gold", "$$new.gold"] } } }], whenNotMatched: "insert" } }]).toArray());
    for (const w of await this.c("rewards").find({ season, paid: { $exists: false } }).sort({ _id: 1 }).toArray()) await this.tx(async (session) => { await this.c("rewards").updateOne({ _id: w._id, paid: { $exists: false } }, { $set: { paid: this.now() } }, { session }); await this.c("players").updateOne({ _id: w.player }, { $inc: { gold: Long.fromNumber(w.gold) } }, { session }); await this.c("ledger").insertOne({ _id: this.id("l"), player: w.player, ref: `season:${season}`, why: "season", gold: w.gold, at: this.now() }, { session }); });
    out.push(await this.c("players").updateMany({ "mmr.solo.games": { $gt: 0 } }, [{ $set: { history: { $concatArrays: [{ $ifNull: ["$history", []] }, [{ season, r: "$mmr.solo.r", games: "$mmr.solo.games" }]] }, "mmr.solo": { r: { $toInt: { $round: { $avg: ["$mmr.solo.r", 1200] } } }, rd: { $min: [350, { $multiply: ["$mmr.solo.rd", 1.5] }] }, games: 0, streak: 0 } } }]));
    await this.c("standings").aggregate([{ $match: { season } }, { $sort: { points: -1, _id: 1 } }, { $out: `archive_${season}` }]).toArray();
    await this.c(`archive_${season}`).createIndex({ points: -1 }); await this.c(`archive_${season}`).rename("last_season", { dropTarget: true });
    this.season++; out.push(await this.c("seasons").bulkWrite([{ updateOne: { filter: { _id: season }, update: { $set: { state: "over", to: this.now() } } } }, { replaceOne: { filter: { _id: this.season }, replacement: { from: this.now(), state: "running", tiers: [{ n: "bronze", at: 0 }, { n: "silver", at: 800 }, { n: "gold", at: 1300 }] }, upsert: true } }]));
    return out;
  }
  economy() { return this.c("ledger").aggregate([{ $group: { _id: { why: "$why", hour: { $dateTrunc: { date: "$at", unit: "hour", binSize: 6 } } }, n: { $sum: 1 }, gold: { $sum: "$gold" }, big: { $max: { $abs: "$gold" } } } }, { $sort: { "_id.hour": 1, "_id.why": 1 } }, { $group: { _id: "$_id.why", days: { $push: { h: "$_id.hour", gold: "$gold", n: "$n" } }, gold: { $sum: "$gold" }, dev: { $stdDevPop: "$big" } } }, { $set: { dev: { $round: ["$dev", 6] } } }, { $sort: { gold: -1, _id: 1 } }]).toArray(); }
  popular() { return this.c("inventories").aggregate([{ $unwind: "$bags" }, { $unwind: { path: "$bags.items", includeArrayIndex: "at" } }, { $unwind: { path: "$bags.items.affixes", preserveNullAndEmptyArrays: true } }, { $group: { _id: { r: "$bags.items.rarity", k: "$bags.items.affixes.k" }, n: { $sum: 1 }, avg: { $avg: "$bags.items.affixes.v" }, owners: { $addToSet: "$_id" }, best: { $top: { sortBy: { "bags.items.affixes.v": -1, "bags.items.uid": 1 }, output: { u: "$bags.items.uid", v: "$bags.items.affixes.v" } } } } }, { $set: { owners: { $size: "$owners" }, avg: { $round: ["$avg", 6] } } }, { $sort: { n: -1, "_id.r": 1, "_id.k": 1 } }]).toArray(); }
  findItems(text) { return this.c("itemDefs").find({ $text: { $search: text } }, { projection: { name: 1, score: { $meta: "textScore" } } }).sort({ score: { $meta: "textScore" }, _id: 1 }).limit(8).toArray(); }
}

/** What must always hold. Returns the rules that are broken. */
export async function audit(db) {
  const bad = [];
  const dup = await db.collection("inventories").aggregate([{ $unwind: "$bags" }, { $unwind: "$bags.items" }, { $project: { uid: "$bags.items.uid", at: "$_id", where: "bag" } }, { $unionWith: { coll: "auctions", pipeline: [{ $match: { status: "open" } }, { $project: { uid: "$item.uid", at: "$seller", where: "auction" } }] } }, { $group: { _id: "$uid", n: { $sum: 1 }, at: { $push: "$at" }, where: { $push: "$where" } } }, { $lookup: { from: "items", localField: "_id", foreignField: "_id", as: "r" } }, { $match: { $or: [{ n: { $gt: 1 } }, { $expr: { $or: [{ $ne: [{ $first: "$r.owner" }, { $first: "$at" }] }, { $ne: [{ $first: "$r.where" }, { $first: "$where" }] }] } }] } }]).toArray();
  if (dup.length) bad.push(["items twice or in the wrong place", dup.slice(0, 5)]);
  const held = (await db.collection("inventories").aggregate([{ $project: { n: { $sum: { $map: { input: "$bags", in: { $size: "$$this.items" } } } } } }, { $group: { _id: null, n: { $sum: "$n" } } }]).next())?.n || 0, listed = await db.collection("auctions").countDocuments({ status: "open" }), known = await db.collection("items").countDocuments();
  if (held + listed !== known) bad.push(["items lost", { held, listed, known }]);
  const gold = await db.collection("ledger").aggregate([{ $group: { _id: "$player", sum: { $sum: "$gold" } } }, { $lookup: { from: "players", localField: "_id", foreignField: "_id", as: "p" } }, { $match: { $expr: { $ne: ["$sum", { $first: "$p.gold" }] } } }]).toArray();
  if (gold.length) bad.push(["gold differs from the ledger", gold.slice(0, 3).map((g) => [g._id, g.sum, g.p[0]?.gold])]);
  const g = await db.collection("guilds").aggregate([{ $unwind: "$members" }, { $lookup: { from: "players", localField: "members.id", foreignField: "_id", as: "p" } }, { $match: { $expr: { $ne: ["$_id", { $first: "$p.guild" }] } } }]).toArray(), gp = await db.collection("players").countDocuments({ guild: { $exists: true } }), gm = (await db.collection("guilds").aggregate([{ $group: { _id: null, n: { $sum: { $size: "$members" } } } }]).next())?.n || 0;
  if (g.length || gp !== gm) bad.push(["guild members", { wrong: g.length, gp, gm }]);
  const sc = await db.collection("guilds").find({ $expr: { $ne: ["$score", "$bank.gold"] } }).toArray(); if (sc.length) bad.push(["guild banks", sc.length]);
  return bad;
}
