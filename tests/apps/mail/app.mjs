// The email service. It doesn't know which server it talks to. The caller gives ids and the time, so that two runs can be compared.
import { Binary } from "mongodb";
import { compile } from "./search.mjs";

export const DAY = 86400e3;
const SUBJECT = /^\s*((re|fwd?|aw|sv|antw|tr)\s*(\[\d+\])?\s*:\s*)+/i;
export const plainSubject = (s) => s.replace(SUBJECT, "").replace(/\s+/g, " ").trim().toLowerCase();
const SYSTEM = ["inbox", "sent", "spam", "trash", "archive", "snoozed"];

export class Mail {
  constructor(client, db, { txn = {}, keepTombstones = 30 * 86400 } = {}) {
    this.client = client; this.db = db; this.txn = txn; this.keepTombstones = keepTombstones;
    for (const c of ["mailboxes", "messages", "threads", "labels", "filters", "blobs", "tombstones", "devices", "holds", "outbox"]) this[c] = db.collection(c);
  }
  async setup() {
    await this.db.dropDatabase();
    await this.db.createCollection("messages", { changeStreamPreAndPostImages: { enabled: true }, validator: { $jsonSchema: { bsonType: "object", required: ["box", "uid", "modseq", "thread", "at", "labels", "size"], properties: {
      labels: { bsonType: "array", uniqueItems: true, maxItems: 60, items: { bsonType: "string", minLength: 1 } }, size: { bsonType: ["int", "long"], minimum: 0 }, attachments: { bsonType: "array", items: { bsonType: "object", required: ["name", "blob"] } } } } } });
    await this.db.createCollection("labels", { collation: { locale: "en", strength: 2 } });
    await this.messages.createIndexes([
      { key: { box: 1, uid: 1 }, unique: true }, { key: { box: 1, modseq: 1 } }, { key: { box: 1, labels: 1, at: -1, _id: -1 } }, { key: { box: 1, thread: 1, at: 1 } },
      { key: { box: 1, mid: 1 }, unique: true, partialFilterExpression: { mid: { $exists: true } } }, { key: { box: 1, "from.addr": 1, at: -1 } }, { key: { box: 1, "to.addr": 1, at: -1 } },
      { key: { box: 1, at: -1, _id: -1 }, name: "unread", partialFilterExpression: { "flags.read": false } }, { key: { box: 1, subjectKey: 1, at: -1 } },
      { key: { snoozeUntil: 1 }, sparse: true }, { key: { box: 1, size: -1 }, name: "large", partialFilterExpression: { size: { $gte: 1000000 } } }, { key: { "headers.$**": 1 } },
      { key: { "attachments.blob": 1 }, sparse: true }, { key: { holds: 1 }, sparse: true }, { key: { expireAt: 1 }, expireAfterSeconds: 0, partialFilterExpression: { held: false } },
      { key: { box: 1, subject: "text", body: "text", "attachments.name": "text", "from.name": "text" }, name: "words", weights: { subject: 10, "from.name": 5, "attachments.name": 3 }, default_language: "english", language_override: "lang" },
    ]);
    await this.threads.createIndexes([{ key: { box: 1, labels: 1, lastAt: -1, _id: -1 } }, { key: { box: 1, mids: 1 } }, { key: { box: 1, people: 1, lastAt: -1 } }]);
    await this.labels.createIndexes([{ key: { box: 1, name: 1 }, unique: true }]);
    await this.filters.createIndexes([{ key: { box: 1, order: 1 } }]);
    await this.tombstones.createIndexes([{ key: { box: 1, modseq: 1 } }, { key: { goneAt: 1 }, expireAfterSeconds: this.keepTombstones }]);
    await this.blobs.createIndexes([{ key: { refs: 1 }, partialFilterExpression: { refs: { $lte: 0 } } }]);
    await this.db.createCollection("unread_by_person", { viewOn: "messages", pipeline: [{ $match: { "flags.read": false, labels: { $ne: "trash" } } }, { $group: { _id: { box: "$box", from: "$from.addr" }, n: { $sum: 1 }, last: { $max: "$at" } } }] });
  }
  inTransaction(work) { return this.client.withSession((s) => s.withTransaction(() => work(s), this.txn)); }

  async openMailbox(box, address, now) {
    await this.mailboxes.insertOne({ _id: box, address, uidNext: 1, modseq: 0, used: 0, count: 0, retention: [], opened: now });
    await this.labels.insertMany(SYSTEM.map((name) => ({ _id: `${box}/${name}`, box, name, system: true, total: 0, unread: 0 })));
  }
  // reserves numbers: each change of a mailbox gets the next modseq, so that a device can ask for what is newer than its token
  async step(s, box, uids = 0, extra = {}) {
    const m = await this.mailboxes.findOneAndUpdate({ _id: box }, { $inc: { modseq: 1, uidNext: uids, ...extra } }, { session: s, returnDocument: "after" });
    if (!m) throw new Error("no such mailbox");
    return m;
  }
  // changes of the counters of labels from the messages before and after
  async recount(s, box, before, after) {
    const d = new Map(), add = (m, sign) => { for (const l of m.labels) { const x = d.get(l) ?? d.set(l, [0, 0]).get(l); x[0] += sign; if (!m.flags.read) x[1] += sign; } };
    before.forEach((m) => add(m, -1)); after.forEach((m) => add(m, 1));
    const ops = [...d].filter(([, x]) => x[0] || x[1]).sort(([a], [b]) => (a < b ? -1 : 1)).map(([name, [total, unread]]) => ({ updateOne: { filter: { box, name }, update: { $inc: { total, unread }, $setOnInsert: { _id: `${box}/${name}` } }, upsert: true } }));
    if (ops.length) await this.labels.bulkWrite(ops, { session: s, ordered: false });
  }
  // a thread's summary is made anew from its messages
  async summarize(s, box, ids) {   // $merge isn't allowed in a transaction, so the summary is read and written back
    ids = [...new Map(ids.map((i) => [String(i), i])).values()]; if (!ids.length) return;
    const found = await this.messages.aggregate([{ $match: { box, thread: { $in: ids } } }, { $sort: { thread: 1, at: 1, _id: 1 } },
      { $group: { _id: "$thread", subject: { $first: "$subject" }, count: { $sum: 1 }, unread: { $sum: { $cond: ["$flags.read", 0, 1] } }, starred: { $max: "$flags.starred" }, firstAt: { $min: "$at" }, lastAt: { $max: "$at" }, last: { $last: { id: "$_id", from: "$from", snippet: { $substrCP: ["$body", 0, 40] } } }, size: { $sum: "$size" }, sets: { $push: "$labels" }, who: { $push: { $concatArrays: [["$from.addr"], "$to.addr"] } }, mids: { $push: "$mid" }, files: { $sum: { $size: { $ifNull: ["$attachments", []] } } } } },
      { $project: { subject: 1, count: 1, unread: 1, starred: 1, firstAt: 1, lastAt: 1, last: 1, size: 1, mids: 1, files: 1, labels: { $sortArray: { input: { $reduce: { input: "$sets", initialValue: [], in: { $setUnion: ["$$value", "$$this"] } } }, sortBy: 1 } }, people: { $sortArray: { input: { $reduce: { input: "$who", initialValue: [], in: { $setUnion: ["$$value", "$$this"] } } }, sortBy: 1 } } } }, { $sort: { _id: 1 } }], { session: s }).toArray();
    const here = new Set(found.map((t) => String(t._id)));
    await this.threads.bulkWrite([...found.map(({ _id, ...t }) => ({ replaceOne: { filter: { _id }, replacement: { box, ...t }, upsert: true } })), ...ids.filter((i) => !here.has(String(i))).map((_id) => ({ deleteOne: { filter: { _id } } }))], { session: s });
  }

  // ---- mail comes in
  deliver(box, mail, now) {
    return this.inTransaction(async (s) => {
      const session = s, o = { session };
      if (await this.messages.findOne({ box, mid: mail.mid }, { ...o, projection: { _id: 1 } })) return { duplicate: true };
      const key = plainSubject(mail.subject), refs = [...(mail.references ?? []), ...(mail.inReplyTo ? [mail.inReplyTo] : [])];
      // by its references, or else by its subject among the last week's
      let linked = refs.length ? await this.threads.find({ box, mids: { $in: refs } }, o).sort({ firstAt: 1, _id: 1 }).toArray() : [];
      if (!linked.length && SUBJECT.test(mail.subject)) {
        const near = await this.messages.findOne({ box, subjectKey: key, at: { $gte: new Date(+now - 7 * DAY) } }, { ...o, sort: { at: -1, _id: -1 }, projection: { thread: 1 } });
        if (near) linked = [{ _id: near.thread }];
      }
      const m = await this.step(s, box, 1, { count: 1, used: mail.size }), thread = linked[0]?._id ?? mail._id;
      if (linked.length > 1) await this.messages.updateMany({ box, thread: { $in: linked.slice(1).map((t) => t._id) } }, { $set: { thread, modseq: m.modseq } }, o);   // the missing link of two threads
      const { references, inReplyTo, ...rest } = mail;
      const doc = { ...rest, ...(refs.length ? { refs } : {}), box, uid: m.uidNext - 1, modseq: m.modseq, thread, at: now, subjectKey: key, labels: mail.sent ? ["sent"] : ["inbox"], flags: { read: !!mail.sent, starred: false }, held: false };
      await this.messages.insertOne(doc, o);
      for (const a of mail.attachments ?? []) await this.blobs.updateOne({ _id: a.blob }, { $inc: { refs: 1 }, $setOnInsert: { size: a.size, type: a.type, data: new Binary(Buffer.alloc(64, a.blob)) } }, { ...o, upsert: true });
      // the user's filters are queries: does the new message answer them?
      const hit = [];
      if (!mail.sent) for (const f of await this.filters.find({ box, off: { $ne: true } }, o).sort({ order: 1, _id: 1 }).toArray()) {
        const r = await this.messages.updateOne({ $and: [{ _id: mail._id }, JSON.parse(f.query, revive)] }, this.action(f.do, now), o);
        if (r.matchedCount) { hit.push(f._id); if (f.stop) break; }
      }
      const after = await this.messages.findOne({ _id: mail._id }, { ...o, projection: { labels: 1, flags: 1, thread: 1 } });
      await this.recount(s, box, [], [after]);
      await this.summarize(s, box, [thread, ...linked.map((t) => t._id)]);
      return { uid: doc.uid, thread, merged: linked.length > 1 ? linked.length : 0, filters: hit, labels: after.labels, flags: after.flags };
    });
  }
  action(a, now) {
    return [{ $set: { labels: { $sortArray: { input: { $setDifference: [{ $setUnion: ["$labels", a.add ?? []] }, a.remove ?? []] }, sortBy: 1 } }, ...(a.read === undefined ? {} : { "flags.read": a.read }), ...(a.star === undefined ? {} : { "flags.starred": a.star }), ...(a.keepDays ? { expireAt: { $dateAdd: { startDate: "$at", unit: "day", amount: a.keepDays } } } : {}) } }];
  }
  async addFilter(box, id, order, text, act, stop = false) {
    const query = JSON.stringify(compile(text, { text: false }).filter);
    await this.filters.insertOne({ _id: id, box, order, text, query, do: act, ...(stop ? { stop } : {}) }); return query;
  }

  // ---- changes to messages that a query names: a few or a whole mailbox. In steps, so that no transaction grows without end
  async change(box, filter, act, now, { chunk = 500 } = {}) {
    let matched = 0, modified = 0, last = null;
    for (;;) {
      const n = await this.inTransaction(async (s) => {
        const o = { session: s }, before = await this.messages.find({ $and: [{ box }, ...(last === null ? [] : [{ uid: { $gt: last } }]), filter] }, { ...o, projection: { uid: 1, labels: 1, flags: 1, thread: 1 }, sort: { uid: 1 }, limit: chunk }).toArray();
        if (!before.length) return null;
        const { modseq } = await this.step(s, box), ids = before.map((m) => m._id), [set] = this.action(act, now);
        const u = await this.messages.updateMany({ _id: { $in: ids } }, [set, { $set: { modseq } }], o);
        await this.recount(s, box, before, await this.messages.find({ _id: { $in: ids } }, { ...o, projection: { labels: 1, flags: 1 } }).toArray());
        await this.summarize(s, box, before.map((m) => m.thread));
        return { matched: before.length, modified: u.modifiedCount, last: before.at(-1).uid };
      });
      if (!n) return { matched, modified }; matched += n.matched; modified += n.modified; last = n.last;
    }
  }
  // gone for good, except what is held
  async purge(box, filter, now, { chunk = 500 } = {}) {
    let gone = 0, freed = 0;
    for (;;) {
      const n = await this.inTransaction(async (s) => {
        const o = { session: s }, before = await this.messages.find({ $and: [{ box, held: { $ne: true } }, filter] }, { ...o, projection: { uid: 1, labels: 1, flags: 1, thread: 1, size: 1, attachments: 1 }, sort: { uid: 1 }, limit: chunk }).toArray();
        if (!before.length) return 0;
        const size = before.reduce((a, m) => a + m.size, 0), { modseq } = await this.step(s, box, 0, { used: -size, count: -before.length });
        await this.tombstones.insertMany(before.map((m) => ({ _id: `${box}/${m.uid}`, box, uid: m.uid, message: m._id, modseq, goneAt: now })), o);
        const d = await this.messages.deleteMany({ _id: { $in: before.map((m) => m._id) } }, o); if (d.deletedCount !== before.length) throw new Error(`${d.deletedCount} of ${before.length} deleted`);
        const blobs = new Map(); for (const m of before) for (const a of m.attachments ?? []) blobs.set(a.blob, (blobs.get(a.blob) ?? 0) + 1);
        if (blobs.size) { await this.blobs.bulkWrite([...blobs].map(([_id, k]) => ({ updateOne: { filter: { _id }, update: { $inc: { refs: -k } } } })), o); await this.blobs.deleteMany({ refs: { $lte: 0 } }, o); }
        await this.recount(s, box, before, []); await this.summarize(s, box, before.map((m) => m.thread));
        freed += size; return before.length;
      });
      if (!n) return { gone, freed }; gone += n;
    }
  }
  async snooze(box, ids, until) {
    await this.change(box, { _id: { $in: ids } }, { add: ["snoozed"], remove: ["inbox"] }, until);
    return (await this.messages.updateMany({ _id: { $in: ids } }, { $set: { snoozeUntil: until } })).modifiedCount;
  }
  async wake(now) {
    const woken = [];
    for (let m; (m = await this.messages.findOneAndUpdate({ snoozeUntil: { $lte: now } }, { $unset: { snoozeUntil: 1 }, $set: { wokenAt: now } }, { sort: { snoozeUntil: 1, _id: 1 }, projection: { box: 1, snoozeUntil: 1 } }));) { woken.push(m); await this.change(m.box, { _id: m._id }, { add: ["inbox"], remove: ["snoozed"], read: false }, now); }
    return woken;
  }

  // ---- retention and legal hold
  async hold(id, boxes, text, now) {
    const { filter } = compile(text, { text: false }); await this.holds.insertOne({ _id: id, boxes, text, at: now });
    return (await this.messages.updateMany({ $and: [{ box: { $in: boxes } }, filter] }, { $addToSet: { holds: id }, $set: { held: true } })).modifiedCount;
  }
  async release(id) {
    await this.holds.deleteOne({ _id: id });
    return (await this.messages.updateMany({ holds: id }, [{ $set: { holds: { $setDifference: ["$holds", [id]] } } }, { $set: { held: { $gt: [{ $size: "$holds" }, 0] }, holds: { $cond: [{ $eq: ["$holds", []] }, "$$REMOVE", "$holds"] } } }])).modifiedCount;
  }
  setRetention(box, rules) { return this.mailboxes.updateOne({ _id: box }, { $set: { retention: rules } }); }
  // which messages are past the shortest time of any of their labels? The rules are in the mailbox, so this is a join
  async expired(now) {
    return this.mailboxes.aggregate([{ $match: { "retention.0": { $exists: true } } }, { $unwind: "$retention" }, { $lookup: { from: "messages", let: { box: "$_id", label: "$retention.label", limit: { $dateSubtract: { startDate: now, unit: "day", amount: "$retention.days" } } },
      pipeline: [{ $match: { $expr: { $and: [{ $eq: ["$box", "$$box"] }, { $lt: ["$at", "$$limit"] }, { $in: ["$$label", "$labels"] }, { $not: ["$held"] }] } } }, { $project: { size: 1 } }], as: "old" } }, { $unwind: "$old" },
      { $group: { _id: "$_id", ids: { $addToSet: "$old._id" }, sizes: { $sum: "$old.size" } } }, { $set: { ids: { $sortArray: { input: "$ids", sortBy: 1 } } } }, { $sort: { _id: 1 } }]).toArray();
  }
  async retain(now) { const out = []; for (const b of await this.expired(now)) out.push([b._id, await this.purge(b._id, { _id: { $in: b.ids } }, now)]); return out; }

  // ---- devices
  // what changed since the token, oldest first. A page never ends within a modseq, or the rest of it would be lost
  // Both reads see one moment: otherwise a change between them would be passed over
  sync(box, token, limit = 100) {
    return this.client.withSession({ snapshot: true }, async (session) => {
      const o = { projection: { _id: 0, uid: 1, modseq: 1, labels: 1, flags: 1, thread: 1 }, session };
      let changed = await this.messages.find({ box, modseq: { $gt: token } }, { ...o, sort: { modseq: 1, uid: 1 }, limit: limit + 1 }).toArray(), to = null;
      const more = changed.length > limit;
      if (more) {
        const first = changed[0].modseq, last = changed.at(-1).modseq;
        if (first === last) { to = first; changed = await this.messages.find({ box, modseq: to }, { ...o, sort: { uid: 1 } }).toArray(); } else { to = last - 1; changed = changed.filter((m) => m.modseq < last); }
      }
      const gone = await this.tombstones.find({ box, modseq: { $gt: token, ...(to === null ? {} : { $lte: to }) } }, { projection: { _id: 0, uid: 1, modseq: 1 }, sort: { modseq: 1, uid: 1 }, session }).toArray();
      return { changed, gone, more, token: to ?? Math.max(token, ...changed.map((m) => m.modseq), ...gone.map((g) => g.modseq)) };
    });
  }

  // ---- reading
  page(box, label, { before, limit = 25 } = {}) {
    return this.threads.find({ box, labels: label, ...(before ? { $or: [{ lastAt: { $lt: before.lastAt } }, { lastAt: before.lastAt, _id: { $lt: before._id } }] } : {}) }, { sort: { lastAt: -1, _id: -1 }, limit, projection: { mids: 0 } }).toArray();
  }
  thread(box, id) { return this.messages.find({ box, thread: id }).sort({ at: 1, _id: 1 }).toArray(); }
  search(box, text, { limit = 30, skip = 0, sort } = {}) {
    const { filter, words } = compile(text), by = sort ?? (words ? "relevance" : "newest");
    return this.messages.find({ box, ...filter }, { projection: { subject: 1, from: 1, at: 1, labels: 1, ...(by === "relevance" ? { score: { $meta: "textScore" } } : {}) }, sort: { ...(by === "relevance" ? { score: { $meta: "textScore" } } : by === "largest" ? { size: -1 } : { at: -1 }), _id: -1 }, skip, limit }).toArray();
  }
  count(box, text) { return this.messages.countDocuments({ box, ...compile(text).filter }); }
  facets(box, text) {
    const { filter } = compile(text, { text: false });
    return this.messages.aggregate([{ $match: { box, ...filter } }, { $facet: { labels: [{ $unwind: "$labels" }, { $sortByCount: "$labels" }, { $sort: { count: -1, _id: 1 } }, { $limit: 8 }], people: [{ $group: { _id: "$from.addr", n: { $sum: 1 }, names: { $addToSet: "$from.name" } } }, { $sort: { n: -1, _id: 1 } }, { $limit: 5 }, { $set: { names: { $sortArray: { input: "$names", sortBy: 1 } } } }],
      months: [{ $group: { _id: { $dateTrunc: { date: "$at", unit: "month" } }, n: { $sum: 1 }, bytes: { $sum: "$size" } } }, { $sort: { _id: 1 } }], files: [{ $unwind: "$attachments" }, { $group: { _id: { $last: { $split: [{ $toLower: "$attachments.name" }, "."] } }, n: { $sum: 1 }, bytes: { $sum: "$attachments.size" } } }, { $sort: { n: -1, _id: 1 } }], sizes: [{ $bucket: { groupBy: "$size", boundaries: [0, 1000, 10000, 100000, 1000000], default: "huge", output: { n: { $sum: 1 } } } }] } }]).toArray();
  }
  report(kind, box) { return REPORTS[kind](this, box).toArray(); }
}
const revive = (k, v) => (typeof v === "string" && /^\d{4}-\d\d-\d\dT.*Z$/.test(v) ? new Date(v) : v);

export const REPORTS = {
  // how long until somebody answers, by who was asked
  replies: (m, box) => m.messages.aggregate([{ $match: { box, refs: { $exists: true } } }, { $lookup: { from: "messages", let: { r: { $last: "$refs" } }, pipeline: [{ $match: { $expr: { $and: [{ $eq: ["$box", box] }, { $eq: ["$mid", "$$r"] }] } } }, { $project: { at: 1, from: 1 } }], as: "asked" } }, { $unwind: "$asked" },
    { $group: { _id: "$from.addr", n: { $sum: 1 }, median: { $median: { input: { $dateDiff: { startDate: "$asked.at", endDate: "$at", unit: "minute" } }, method: "approximate" } }, slowest: { $max: { $dateDiff: { startDate: "$asked.at", endDate: "$at", unit: "hour" } } } } }, { $sort: { n: -1, _id: 1 } }, { $limit: 20 }]),
  // the longest chains of answers
  chains: (m, box) => m.messages.aggregate([{ $match: { box, refs: { $exists: false } } }, { $sort: { at: 1, _id: 1 } }, { $limit: 60 }, { $graphLookup: { from: "messages", startWith: "$mid", connectFromField: "mid", connectToField: "refs", as: "below", maxDepth: 12, depthField: "d", restrictSearchWithMatch: { box } } }, { $project: { mid: 1, n: { $size: "$below" }, deep: { $max: "$below.d" }, people: { $size: { $setUnion: ["$below.from.addr", ["$from.addr"]] } } } }, { $sort: { n: -1, _id: 1 } }, { $limit: 15 }]),
  // mail by weekday and hour where the user lives
  hours: (m, box) => m.messages.aggregate([{ $match: { box } }, { $group: { _id: { d: { $isoDayOfWeek: { date: "$at", timezone: "America/New_York" } }, h: { $hour: { date: "$at", timezone: "America/New_York" } } }, n: { $sum: 1 }, unread: { $sum: { $cond: ["$flags.read", 0, 1] } } } }, { $sort: { "_id.d": 1, "_id.h": 1 } }]),
  // what fills the mailbox: each label's share, counting a message once for each label
  storage: (m, box) => m.messages.aggregate([{ $match: { box } }, { $unwind: "$labels" }, { $group: { _id: "$labels", bytes: { $sum: "$size" }, n: { $sum: 1 }, biggest: { $top: { sortBy: { size: -1, _id: 1 }, output: { id: "$_id", size: "$size" } } } } }, { $setWindowFields: { sortBy: { bytes: -1 }, output: { rank: { $rank: {} }, all: { $sum: "$bytes", window: { documents: ["unbounded", "unbounded"] } } } } }, { $set: { share: { $round: [{ $divide: ["$bytes", { $max: ["$all", 1] }] }, 4] } } }, { $sort: { rank: 1, _id: 1 } }]),
  // the running size of a mailbox by week, weeks without mail too
  growth: (m, box) => m.messages.aggregate([{ $match: { box } }, { $group: { _id: { $dateTrunc: { date: "$at", unit: "week", startOfWeek: "monday" } }, bytes: { $sum: "$size" }, n: { $sum: 1 } } }, { $densify: { field: "_id", range: { step: 1, unit: "week", bounds: "full" } } }, { $setWindowFields: { sortBy: { _id: 1 }, output: { total: { $sum: "$bytes", window: { documents: ["unbounded", "current"] } }, usual: { $avg: "$n", window: { range: [-28, 0], unit: "day" } } } } }, { $sort: { _id: 1 } }]),
  // whom to suggest when somebody types a name: how often, how lately, both ways
  contacts: (m, box) => m.messages.aggregate([{ $match: { box, labels: { $nin: ["spam", "trash"] } } }, { $project: { p: { $concatArrays: [[{ a: "$from.addr", w: 1 }], { $map: { input: "$to", in: { a: "$$this.addr", w: 3 } } }] }, at: 1 } }, { $unwind: "$p" }, { $group: { _id: "$p.a", score: { $sum: "$p.w" }, last: { $max: "$at" } } }, { $sort: { score: -1, last: -1, _id: 1 } }, { $limit: 25 }]),
  // the same mail twice, from lists: equal subject, size and sender within a day
  doubles: (m, box) => m.messages.aggregate([{ $match: { box } }, { $setWindowFields: { partitionBy: { s: "$subjectKey", z: "$size", f: "$from.addr" }, sortBy: { at: 1 }, output: { near: { $count: {}, window: { range: [-1, 0], unit: "day" } } } } }, { $match: { near: { $gt: 1 } } }, { $sort: { at: 1, _id: 1 } }, { $project: { near: 1, subject: 1 } }, { $limit: 50 }]),
  // two newest unread of each label, with the label's own counters beside
  digest: (m, box) => m.labels.aggregate([{ $match: { box } }, { $sort: { name: 1 } }, { $lookup: { from: "messages", localField: "name", foreignField: "labels", pipeline: [{ $match: { box, "flags.read": false } }, { $sort: { at: -1, _id: -1 } }, { $limit: 2 }, { $project: { subject: 1, from: "$from.addr" } }], as: "newest" } }, { $project: { name: 1, total: 1, unread: 1, newest: 1 } }]),
  headers: (m, box) => m.messages.aggregate([{ $match: { box, "headers.x-list": { $exists: true } } }, { $project: { h: { $objectToArray: "$headers" } } }, { $unwind: "$h" }, { $group: { _id: "$h", n: { $sum: 1 } } }, { $sort: { n: -1, "_id.k": 1, "_id.v": 1 } }, { $limit: 30 }]),
  people: (m, box) => m.db.collection("unread_by_person").aggregate([{ $match: { "_id.box": box } }, { $sort: { n: -1, _id: 1 } }, { $limit: 20 }]),
};
