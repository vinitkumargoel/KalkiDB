// An insurance company: policies in two times, rating, endorsements, claims, reinsurance. Doesn't know which server it talks to.
//
// Two times: a version of a policy is valid from `vf` until before `vt` (what is insured when), and was on record from `rf` until before `rt`
// (what the company believed when). Nothing is ever overwritten: a correction closes `rt` of the old versions and adds new ones.
import { dec, day, addDays, FAR } from "./lib.js";
const no = (m) => { throw Object.assign(new Error(m), { business: true }); };
const Z = dec(0);
const cents = (e) => ({ $round: [e, 2] });
export const COVERS = ["liability", "collision", "theft", "glass", "legal"];
export const PRODUCTS = ["motor", "home", "marine"];
export const REGIONS = ["north", "south", "east", "west", "islands"];

export class Insurance {
  constructor(client, name) { this.client = client; this.db = client.db(name); for (const c of ["rates", "policies", "versions", "ledger", "claims", "moves", "treaties", "cessions", "earned"]) this[c] = this.db.collection(c); }

  async create() {
    await this.db.dropDatabase();
    const money = { bsonType: "decimal" };
    await this.db.createCollection("versions", { validator: { $and: [
      { $jsonSchema: { title: "Policy version", bsonType: "object", required: ["pol", "n", "vf", "vt", "rf", "rt", "status", "annual"], properties: {
        n: { bsonType: "int", minimum: 1 }, status: { enum: ["active", "cancelled", "suspended"] }, annual: { ...money, minimum: Z },
        risk: { bsonType: "object", required: ["product", "region", "age", "sum"], properties: { age: { bsonType: "int", minimum: 0, maximum: 120, description: "years" }, sum: { ...money, exclusiveMinimum: true, minimum: Z }, covers: { bsonType: "array", minItems: 1, uniqueItems: true, items: { bsonType: "object", required: ["code", "limit", "ded"], properties: { code: { enum: COVERS } } } } } } } } },
      { $expr: { $and: [{ $lt: ["$vf", "$vt"] }, { $lt: ["$rf", "$rt"] }] } }] } });
    await this.db.createCollection("claims", { changeStreamPreAndPostImages: { enabled: true } });
    await this.db.createCollection("moves", { clusteredIndex: { key: { _id: 1 }, unique: true } });
    await this.versions.createIndexes([
      { key: { pol: 1, rt: 1, vf: 1 } }, { key: { pol: 1, n: 1 }, unique: true },
      { key: { pol: 1, vf: 1 }, name: "current", unique: true, partialFilterExpression: { rt: FAR } },
      { key: { vf: 1, vt: 1 }, name: "inforce", partialFilterExpression: { rt: FAR, status: "active" } },
      { key: { "risk.covers.code": 1, "risk.region": 1 } }, { key: { "risk.objects.value": -1 }, sparse: true }]);
    await this.policies.createIndexes([{ key: { broker: 1, start: 1 } }, { key: { end: 1, state: 1 } }, { key: { holder: 1 }, collation: { locale: "de", strength: 1 } }, { key: { "extra.$**": 1 } }]);
    await this.rates.createIndexes([{ key: { product: 1, factor: 1, rt: 1, vf: -1 } }]);
    await this.ledger.createIndexes([{ key: { pol: 1, at: 1 } }, { key: { at: 1, kind: 1 } }, { key: { key: 1 }, unique: true }]);
    await this.claims.createIndexes([{ key: { pol: 1, loss: -1 } }, { key: { status: 1, "stages.status": 1 } }, { key: { loss: 1 } }, { key: { "parties.name": "text", cause: "text" } }]);
    await this.moves.createIndexes([{ key: { claim: 1, at: 1 } }, { key: { pol: 1 } }, { key: { at: 1 } }, { key: { kind: 1, amt: -1 } }]);
    await this.cessions.createIndexes([{ key: { claim: 1, treaty: 1, layer: 1 }, unique: true }]);
    await this.db.createCollection("inforce", { viewOn: "versions", pipeline: [{ $match: { rt: FAR, status: "active" } }, { $lookup: { from: "policies", localField: "pol", foreignField: "_id", as: "policy" } }, { $unwind: "$policy" }, { $set: { days: { $dateDiff: { startDate: "$vf", endDate: "$vt", unit: "day" } } } }] });
    await this.db.createCollection("inforce_motor", { viewOn: "inforce", pipeline: [{ $match: { "risk.product": "motor" } }, { $project: { policy: 0, "risk.objects": 0 } }] });
  }

  // Rating tables have two times as well
  async loadRates() {
    const rows = []; let id = 0;
    const add = (product, factor, key, value, vf = "2020-01-01", vt = "9999-12-31", lo, hi) => rows.push({ _id: ++id, product, factor, key, ...(lo === undefined ? {} : { lo, hi }), value: dec(value), vf: day(vf), vt: day(vt), rf: day("2020-01-01"), rt: FAR });
    PRODUCTS.forEach((p, i) => {
      for (const [vf, vt, up] of [["2020-01-01", "2024-01-01", 0], ["2024-01-01", "2025-01-01", 7], ["2025-01-01", "9999-12-31", 13]]) COVERS.forEach((c, j) => add(p, "base", c, `0.00${(i + 2) * 7 + j * 3 + up}${j}`, vf, vt));
      REGIONS.forEach((r, j) => add(p, "region", r, ["1.0", "0.925", "1.1375", "1.05", "1.333333333333333333333333333333333"][j]));
      [[0, 21, "2.15"], [21, 25, "1.65"], [25, 60, "1"], [60, 75, "1.12"], [75, 121, "1.7777777"]].forEach(([lo, hi, v]) => add(p, "age", "band", v, undefined, undefined, lo, hi));
      [["0", "10000", "1.4"], ["10000", "100000", "1.00"], ["100000", "1E+9", "0.8125"]].forEach(([lo, hi, v]) => add(p, "size", "band", v, undefined, undefined, dec(lo), dec(hi)));
    });
    await this.rates.insertMany(rows); return rows.length;
  }
  // a tariff changed after the fact
  async correctRate(product, factor, key, from, value, at) {
    return this.tx(async (session) => {
      const old = await this.rates.find({ product, factor, key, rt: FAR, vt: { $gt: from } }, { session }).sort({ vf: 1, _id: 1 }).toArray();
      if (!old.length) no("no rate");
      await this.rates.updateMany({ _id: { $in: old.map((o) => o._id) } }, { $set: { rt: at } }, { session });
      const top = (await this.rates.find({}, { session }).sort({ _id: -1 }).limit(1).toArray())[0]._id;
      const add = []; for (const o of old) { const { _id, ...r } = o; if (o.vf < from) add.push({ ...r, vt: from, rf: at, rt: FAR }); add.push({ ...r, vf: o.vf < from ? from : o.vf, rf: at, rt: FAR, value: dec(value) }); }
      await this.rates.insertMany(add.map((r, i) => ({ _id: top + 1 + i, ...r })), { session });
      return [old.length, add.length];
    });
  }

  tx(f) { return this.client.withSession((s) => s.withTransaction(() => f(s), { readConcern: { level: "snapshot" }, writeConcern: { w: "majority" } })); }

  // The yearly premium of a risk with the tariff valid on `on`, as known at `known`: one pipeline, exact decimals
  async rate(risk, on, known = FAR, session) {
    const seen = { $and: [{ $lte: ["$vf", on] }, { $gt: ["$vt", on] }, known === FAR ? { $eq: ["$rt", FAR] } : { $and: [{ $lte: ["$rf", known] }, { $gt: ["$rt", known] }] }] };
    const factor = (name, match) => ({ $lookup: { from: "rates", let: { r: "$$ROOT" }, pipeline: [{ $match: { factor: name, $expr: { $and: [{ $eq: ["$product", "$$r.product"] }, seen, match] } } }, { $sort: { _id: 1 } }, { $project: { _id: 0, value: 1, key: 1 } }], as: name } });
    const [r] = await this.db.aggregate([
      { $documents: [risk] },
      factor("base", { $in: ["$key", "$$r.covers.code"] }), factor("region", { $eq: ["$key", "$$r.region"] }),
      factor("age", { $and: [{ $lte: ["$lo", "$$r.age"] }, { $gt: ["$hi", "$$r.age"] }] }), factor("size", { $and: [{ $lte: ["$lo", "$$r.sum"] }, { $gt: ["$hi", "$$r.sum"] }] }),
      { $set: { f: { $reduce: { input: { $concatArrays: ["$region", "$age", "$size"] }, initialValue: dec(1), in: { $multiply: ["$$value", "$$this.value"] } } } } },
      { $project: { f: 1, covers: { $map: { input: "$covers", as: "c", in: { $mergeObjects: ["$$c", { prem: cents({ $multiply: ["$sum", "$f", { $ifNull: [{ $getField: { field: "value", input: { $first: { $filter: { input: "$base", cond: { $eq: ["$$this.key", "$$c.code"] } } } } } }, Z] }, { $subtract: [dec(1), { $min: [dec("0.3"), { $divide: ["$$c.ded", { $add: ["$$c.limit", dec(1)] }] }] }] }] }) }] } } } } },
      { $set: { annual: { $sum: "$covers.prem" }, factors: { $size: { $objectToArray: "$$ROOT" } } } },
    ], { session }).toArray();
    return r;
  }

  // what a set of versions costs: each for its days, rounded one by one
  async written(pol, session, known) {
    const [r] = await this.versions.aggregate([
      { $match: { pol, status: "active", ...(known ? { rf: { $lte: known }, rt: { $gt: known } } : { rt: FAR }) } },
      { $group: { _id: null, sum: { $sum: cents({ $divide: [{ $multiply: ["$annual", { $dateDiff: { startDate: "$vf", endDate: "$vt", unit: "day" } }] }, 365] }) } } }], { session }).toArray();
    return r?.sum ?? Z;
  }
  // books the difference between what the versions cost and what was booked so far
  async book(pol, kind, at, session) {
    const w = await this.written(pol, session);
    const [r] = await this.ledger.aggregate([{ $match: { pol } }, { $group: { _id: null, sum: { $sum: "$amt" }, n: { $sum: 1 } } }, { $project: { n: 1, due: { $subtract: [w, "$sum"] } } }], { session }).toArray();
    const amt = r ? r.due : w; if (Number(amt) === 0 && r) return amt;
    const n = (r?.n ?? 0) + 1;
    await this.ledger.insertOne({ _id: `${pol}/${n}`, key: `${pol}:${at.toISOString()}:${kind}:${n}`, pol, at, kind, amt }, { session });
    await this.policies.updateOne({ _id: pol }, [{ $set: { booked: { $add: [{ $ifNull: ["$booked", Z] }, amt] }, entries: { $add: [{ $ifNull: ["$entries", 0] }, 1] } } }], { session });
    return amt;
  }

  async bind({ pol, holder, broker, risk, from, at, extra }) {
    return this.tx(async (session) => {
      const r = await this.rate(risk, from, undefined, session), to = addDays(from, 365);
      await this.policies.insertOne({ _id: pol, holder, broker, start: from, end: to, state: "bound", last: 1, extra }, { session });
      await this.versions.insertOne({ _id: `${pol}#1`, pol, n: 1, vf: from, vt: to, rf: at, rt: FAR, status: "active", cause: "new", risk: { ...risk, covers: r.covers }, annual: r.annual }, { session });
      return [r, await this.book(pol, "new", at, session)];
    });
  }

  // From day `from` something else is true, recorded at `at`. `from` may lie far back: later versions are rewritten too.
  async change({ pol, from, until, at, cause, set, status }) {
    return this.tx(async (session) => {
      const p = await this.policies.findOneAndUpdate({ _id: pol }, { $currentDate: {}, $set: { touched: at } }, { session, returnDocument: "after" }) ?? no("no policy");
      const end = until ?? p.end, old = await this.versions.find({ pol, rt: FAR, vt: { $gt: from }, vf: { $lt: end } }, { session }).sort({ vf: 1 }).toArray();
      if (!old.length) no("nothing valid then");
      let n = p.last; const add = [];
      for (const v of old) {
        const lo = v.vf < from ? from : v.vf, hi = v.vt > end ? end : v.vt, { _id, ...rest } = v;
        if (v.vf < lo) add.push({ ...rest, n: ++n, vt: lo, rf: at });
        const risk = set ? { ...v.risk, ...set } : v.risk, r = set ? await this.rate({ ...risk, covers: risk.covers.map(({ prem, ...c }) => c) }, p.start, undefined, session) : null;
        add.push({ ...rest, n: ++n, vf: lo, vt: hi, rf: at, status: status ?? v.status, cause, risk: r ? { ...risk, covers: r.covers } : risk, annual: r ? r.annual : v.annual });
        if (v.vt > hi) add.push({ ...rest, n: ++n, vf: hi, rf: at });
      }
      const closed = await this.versions.updateMany({ _id: { $in: old.map((o) => o._id) }, rt: FAR }, { $set: { rt: at } }, { session });
      await this.versions.insertMany(add.map((a) => ({ _id: `${pol}#${a.n}`, ...a })), { session });
      await this.policies.updateOne({ _id: pol }, { $set: { last: n, ...(status === "cancelled" ? { state: "cancelled" } : status === "active" ? { state: "bound" } : {}) }, $push: { history: { $each: [{ at, cause, from }], $sort: { from: 1, at: -1 }, $slice: -6 } } }, { session });
      return [closed.modifiedCount, add.length, await this.book(pol, cause, at, session)];
    });
  }

  async renew(from, to, at) {     // all that end in a window, by $merge
    await this.policies.aggregate([
      { $match: { end: { $gte: from, $lt: to }, state: "bound", renewed: { $exists: false } } },
      { $lookup: { from: "claims", localField: "_id", foreignField: "pol", pipeline: [{ $match: { status: { $ne: "refused" } } }, { $count: "n" }], as: "c" } },
      { $project: { holder: 1, broker: 1, extra: 1, start: "$end", end: { $dateAdd: { startDate: "$end", unit: "day", amount: 365 } }, state: "bound", last: { $literal: 1 }, claims: { $ifNull: [{ $first: "$c.n" }, 0] }, of: "$_id" } },
      { $set: { _id: { $concat: ["$of", "R"] } } }, { $merge: { into: "policies", on: "_id", whenMatched: "fail" } }]).toArray();
    const fresh = await this.policies.find({ of: { $exists: true }, booked: { $exists: false } }).sort({ _id: 1 }).toArray();
    if (fresh.length) await this.versions.aggregate([
      { $match: { pol: { $in: fresh.map((f) => f.of) }, rt: FAR } }, { $sort: { pol: 1, vf: -1 } }, { $group: { _id: "$pol", v: { $first: "$$ROOT" } } },
      { $lookup: { from: "policies", let: { p: { $concat: ["$_id", "R"] } }, pipeline: [{ $match: { $expr: { $eq: ["$_id", "$$p"] } } }], as: "p" } }, { $unwind: "$p" },
      { $replaceWith: { $mergeObjects: ["$v", { _id: { $concat: ["$p._id", "#1"] }, pol: "$p._id", n: 1, vf: "$p.start", vt: "$p.end", rf: at, rt: FAR, cause: "renewal", annual: cents({ $multiply: ["$v.annual", { $switch: { branches: [{ case: { $eq: ["$p.claims", 0] }, then: dec("0.95") }, { case: { $lte: ["$p.claims", 2] }, then: dec("1.1") }], default: dec("1.375") } }] }) }] } },
      { $merge: { into: "versions", whenMatched: "keepExisting" } }]).toArray();
    for (const f of fresh) await this.tx(async (s) => { await this.policies.updateOne({ _id: f.of }, { $set: { renewed: f._id } }, { session: s }); await this.book(f._id, "renewal", at, s); });
    return fresh.map((f) => [f._id, f.claims]);
  }

  // which version covered a day, as known at some moment
  asOf(pol, on, known, session) { return this.versions.findOne({ pol, vf: { $lte: on }, vt: { $gt: on }, rf: { $lte: known }, rt: { $gt: known } }, { session }); }

  async claim({ id, pol, loss, at, cover, cause, est, parties }) {
    return this.tx(async (session) => {
      const v = await this.asOf(pol, loss, at, session), c = v?.risk.covers.find((x) => x.code === cover);
      const status = !v || v.status !== "active" || !c ? "refused" : "open";
      await this.claims.insertOne({ _id: id, pol, loss, reported: at, cover, cause, parties, status, version: v?._id ?? null, limit: c?.limit ?? Z, ded: c?.ded ?? Z, reserve: Z, paid: Z, stages: [], seq: 0 }, { session });
      if (status === "open") await this.move(id, "reserve", est, at, session);
      return status;
    });
  }
  // one booking on a claim. Reserves follow from it in the same update
  async move(id, kind, amt, at, session, more = {}) {
    const c = await this.claims.findOneAndUpdate({ _id: id, status: { $in: ["open", "reopened"] } }, [
      { $set: { seq: { $add: ["$seq", 1] }, was: "$reserve" } },
      { $set: kind === "reserve" ? { reserve: { $max: [Z, { $min: [{ $subtract: ["$limit", "$paid"] }, amt] }] } } : { paid: { $add: ["$paid", amt] }, reserve: { $max: [Z, { $subtract: ["$reserve", amt] }] } } }], { session, returnDocument: "after" });
    if (!c) no("claim is not open");
    const [{ d }] = await this.db.aggregate([{ $documents: [{ a: c.reserve, b: c.was }] }, { $project: { d: { $subtract: ["$a", "$b"] } } }], { session }).toArray();
    await this.moves.insertOne({ _id: `${id}/${String(c.seq).padStart(4, "0")}`, claim: id, pol: c.pol, loss: c.loss, kind, at, amt: kind === "reserve" ? Z : amt, res: d, ...more }, { session });
    return [c.reserve, c.paid];
  }
  reserve(id, amt, at) { return this.tx((s) => this.move(id, "reserve", amt, at, s)); }
  propose(id, stages) { return this.claims.updateOne({ _id: id, status: { $in: ["open", "reopened"] }, "stages.7": { $exists: false } }, { $push: { stages: { $each: stages.map((s) => ({ ...s, status: "proposed", by: [] })), $sort: { due: 1, amt: -1 } } } }); }
  approve(id, who, upTo) { return this.claims.updateOne({ _id: id }, { $addToSet: { "stages.$[s].by": who }, $max: { "stages.$[s].level": upTo } }, { arrayFilters: [{ "s.status": "proposed", "s.amt": { $lte: upTo } }] }); }
  // pays each stage that is due and approved by two, less what is left of the deductible, up to the limit
  async pay(id, at) {
    return this.tx(async (session) => {
      const c = await this.claims.findOne({ _id: id }, { session }) ?? no("no claim"), out = [];
      for (const s of c.stages) {
        if (s.status !== "proposed" || s.due > at || s.by.length < 2) continue;
        const [q] = await this.claims.aggregate([{ $match: { _id: id } }, { $project: { gross: { $sum: { $map: { input: { $filter: { input: "$stages", cond: { $eq: ["$$this.status", "paid"] } } }, in: "$$this.amt" } } }, paid: 1, limit: 1, ded: 1 } },
          { $project: { net: { $max: [Z, { $subtract: [{ $min: ["$limit", { $max: [Z, { $subtract: [{ $add: ["$gross", s.amt] }, "$ded"] }] }] }, "$paid"] }] } } }], { session }).toArray();
        await this.claims.updateOne({ _id: id, stages: { $elemMatch: { n: s.n, status: "proposed" } } }, { $set: { "stages.$.status": "paid", "stages.$.net": q.net, "stages.$.at": at } }, { session });
        out.push(q.net, await this.move(id, "pay", q.net, at, session, { stage: s.n }));
      }
      return out;
    });
  }
  async close(id, at) { return this.tx(async (s) => { const r = await this.move(id, "reserve", Z, at, s); await this.claims.updateOne({ _id: id }, { $set: { status: "closed", closed: at }, $unset: { was: "" } }, { session: s }); return r; }); }
  async reopen(id, est, at) { return this.tx(async (s) => { const u = await this.claims.updateOne({ _id: id, status: "closed" }, { $set: { status: "reopened" }, $rename: { closed: "closedBefore" }, $inc: { reopens: 1 } }, { session: s }); if (!u.modifiedCount) no("not closed"); return this.move(id, "reserve", est, at, s); }); }
  recover(id, amt, at, from) { return this.tx((s) => this.move(id, "recovery", dec("-" + amt), at, s, { from })); }
  // the loss was on another day: maybe another version, maybe none
  async redate(id, loss, at) {
    return this.tx(async (session) => {
      const c = await this.claims.findOne({ _id: id }, { session }) ?? no("no claim"), v = await this.asOf(c.pol, loss, at, session), cov = v?.risk.covers.find((x) => x.code === c.cover);
      await this.claims.updateOne({ _id: id }, [{ $set: { loss, version: v?._id ?? null, limit: cov?.limit ?? Z, disputed: { $or: [{ $not: [cov ? true : false] }, { $gt: ["$paid", cov?.limit ?? Z] }] }, trail: { $concatArrays: [{ $ifNull: ["$trail", []] }, [{ was: "$loss", version: "$version", at }]] } } }], { session });
      return [v?._id ?? null, (await this.moves.updateMany({ claim: id }, { $set: { loss } }, { session })).modifiedCount];
    });
  }

  async loadTreaties() {
    const rows = [];
    for (const year of [2023, 2024, 2025]) {
      rows.push({ _id: `QS${year}`, year, kind: "QS", layer: 0, pct: dec(year === 2024 ? "0.3333333333" : "0.25"), shares: [{ re: "Alpine", pct: dec("0.6") }, { re: "Baltic", pct: dec("0.4") }] });
      [["2000", "5000"], ["7000", "20000"], ["27000", "1000000"]].forEach(([attach, limit], i) => rows.push({ _id: `XL${year}-${i + 1}`, year, kind: "XL", layer: i + 1, attach: dec(attach), limit: dec(limit), shares: [{ re: "Alpine", pct: dec("0.5") }, { re: "Corsair", pct: dec("0.3333") }, { re: "Baltic", pct: dec("0.1667") }] }));
    }
    await this.treaties.insertMany(rows);
  }
  // splits each claim: first the quota share, then the layers on what is left. Rewrites only what changed, and keeps what it was
  async cede(at) {
    await this.claims.aggregate([
      { $match: { status: { $ne: "refused" } } }, { $set: { gross: { $add: ["$paid", "$reserve"] }, year: { $year: "$loss" } } },
      { $lookup: { from: "treaties", localField: "year", foreignField: "year", pipeline: [{ $sort: { layer: 1 } }], as: "t" } },
      { $set: { qs: cents({ $multiply: ["$gross", { $ifNull: [{ $first: { $map: { input: { $filter: { input: "$t", cond: { $eq: ["$$this.kind", "QS"] } } }, in: "$$this.pct" } } }, Z] }] }) } },
      { $unwind: "$t" },
      { $project: { _id: { $concat: ["$_id", "|", "$t._id"] }, claim: "$_id", treaty: "$t._id", layer: "$t.layer", year: 1, amt: { $cond: [{ $eq: ["$t.kind", "QS"] }, "$qs", { $max: [Z, { $min: ["$t.limit", { $subtract: [{ $subtract: ["$gross", "$qs"] }, "$t.attach"] }] }] }] }, shares: "$t.shares" } },
      { $set: { split: { $reduce: { input: { $range: [0, { $size: "$shares" }] }, initialValue: { left: "$amt", to: [] }, in: { $let: { vars: { s: { $arrayElemAt: ["$shares", "$$this"] } }, in: { $let: { vars: { a: { $cond: [{ $eq: ["$$this", { $subtract: [{ $size: "$shares" }, 1] }] }, "$$value.left", cents({ $multiply: ["$amt", "$$s.pct"] })] } }, in: { left: { $subtract: ["$$value.left", "$$a"] }, to: { $concatArrays: ["$$value.to", [{ re: "$$s.re", amt: "$$a" }]] } } } } } } } } } },
      { $project: { claim: 1, treaty: 1, layer: 1, year: 1, amt: 1, to: "$split.to" } },
      { $merge: { into: "cessions", on: ["claim", "treaty", "layer"], let: { new: "$$ROOT", at }, whenMatched: [{ $set: { old: { $cond: [{ $eq: ["$amt", "$$new.amt"] }, "$old", { $concatArrays: [{ $ifNull: ["$old", []] }, [{ amt: "$amt", until: "$$at" }]] }] }, amt: "$$new.amt", to: "$$new.to" } }], whenNotMatched: "insert" } }]).toArray();
    return this.cessions.countDocuments({ amt: { $gt: 0 } });
  }

  // earned premium by policy and month, as known at the end of `known`; a later run says what changed
  async earn(run, known) {
    await this.versions.aggregate([
      { $match: { status: "active", rf: { $lte: known }, rt: { $gt: known } } },
      { $set: { total: cents({ $divide: [{ $multiply: ["$annual", { $dateDiff: { startDate: "$vf", endDate: "$vt", unit: "day" } }] }, 365] }), first: { $dateTrunc: { date: "$vf", unit: "month" } } } },
      { $set: { m: { $map: { input: { $range: [0, { $add: [{ $dateDiff: { startDate: "$first", endDate: "$vt", unit: "month" } }, 1] }] }, in: { $dateAdd: { startDate: "$first", unit: "month", amount: "$$this" } } } } } },
      { $unwind: "$m" }, { $set: { days: { $max: [0, { $dateDiff: { startDate: { $max: ["$vf", "$m"] }, endDate: { $min: ["$vt", { $dateAdd: { startDate: "$m", unit: "month", amount: 1 } }] }, unit: "day" } }] }, all: { $dateDiff: { startDate: "$vf", endDate: "$vt", unit: "day" } } } },
      { $match: { days: { $gt: 0 } } },
      { $group: { _id: { pol: "$pol", m: "$m" }, amt: { $sum: { $divide: [{ $multiply: ["$total", "$days"] }, "$all"] } }, days: { $sum: "$days" }, product: { $first: "$risk.product" } } },
      { $project: { _id: { $concat: ["$_id.pol", "@", { $dateToString: { date: "$_id.m", format: "%Y-%m" } }] }, pol: "$_id.pol", m: "$_id.m", days: 1, product: 1, amt: { $round: ["$amt", 6] }, run: { $literal: run } } },
      { $merge: { into: "earned", whenMatched: [{ $set: { delta: { $subtract: ["$$new.amt", "$amt"] }, before: "$run", amt: "$$new.amt", days: "$$new.days", run: "$$new.run" } }] } }]).toArray();
    const gone = await this.earned.updateMany({ run: { $lt: run }, amt: { $ne: Z } }, [{ $set: { delta: { $multiply: ["$amt", -1] }, amt: Z, run } }]);
    return [await this.earned.countDocuments({}), gone.modifiedCount];
  }
}
