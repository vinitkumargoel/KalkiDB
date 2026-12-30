// A team chat's data layer: workspaces, channels, threads, reactions, unread counts, search, presence, live updates.
// It knows nothing of which server it talks to. Ids and times come from outside, so that two servers can be given the same.
export const PAGE = 20;

export class Chat {
  constructor(client, dbName, { now = () => new Date(), id } = {}) {
    this.client = client; this.db = client.db(dbName); this.now = now; this.id = id;
    for (const c of ["users", "channels", "members", "messages", "notifications", "presence", "drafts", "dailyStats", "leaderboard"]) this[c] = this.db.collection(c);
  }

  async setup() {
    await this.db.createCollection("users", { collation: { locale: "en", strength: 2 } });
    await this.db.createCollection("channels");
    await this.db.createCollection("messages", {
      changeStreamPreAndPostImages: { enabled: true },
      validator: { $jsonSchema: {
        bsonType: "object", required: ["_id", "channelId", "authorId", "seq", "text", "createdAt"],
        properties: {
          text: { bsonType: "string", maxLength: 4000 }, seq: { bsonType: ["int", "long"], minimum: 1 },
          reactions: { bsonType: "array", maxItems: 6, items: { bsonType: "object", required: ["emoji", "users", "count"],
            properties: { emoji: { bsonType: "string", pattern: "^:[a-z0-9_+-]+:$" }, users: { bsonType: "array", uniqueItems: true }, count: { bsonType: ["int", "long"], minimum: 0 } } } },
          attachments: { bsonType: "array", items: { bsonType: "object", required: ["name", "size"], properties: { size: { bsonType: ["int", "long", "double"], maximum: 5e7 } } } },
        },
      } },
    });
    await this.users.createIndexes([{ key: { handle: 1 }, unique: true, name: "handle" }, { key: { "teams.id": 1, "teams.role": 1 }, name: "teams" }]);
    await this.channels.createIndexes([
      { key: { workspaceId: 1, slug: 1 }, unique: true, name: "slug", partialFilterExpression: { archived: false } },
      { key: { dmKey: 1 }, unique: true, sparse: true, name: "dm" }, { key: { workspaceId: 1, lastAt: -1 }, name: "recent" }]);
    await this.members.createIndexes([{ key: { channelId: 1, userId: 1 }, unique: true, name: "pair" }, { key: { userId: 1, unread: -1 }, name: "unread" }]);
    await this.messages.createIndexes([
      { key: { channelId: 1, seq: -1 }, unique: true, name: "page" },
      { key: { parentId: 1, seq: 1 }, name: "thread", partialFilterExpression: { parentId: { $exists: true } } },
      { key: { "reactions.emoji": 1, "reactions.count": -1 }, name: "reactions" },
      { key: { mentions: 1, createdAt: -1 }, name: "mentions" },
      { key: { authorId: 1, createdAt: -1 }, name: "author" },
      { key: { "meta.$**": 1 }, name: "meta" },
      { key: { channelId: 1, text: "text", "attachments.name": "text" }, weights: { text: 5, "attachments.name": 2 }, default_language: "english", name: "search" }]);
    await this.notifications.createIndexes([{ key: { userId: 1, read: 1, at: -1 }, name: "inbox" }, { key: { userId: 1, messageId: 1, kind: 1 }, unique: true, name: "once" }]);
    await this.presence.createIndexes([{ key: { expiresAt: 1 }, expireAfterSeconds: 0, name: "ttl" }]);
    await this.drafts.createIndex({ userId: 1, channelId: 1 }, { unique: true });
    await this.db.createCollection("channelOverview", { viewOn: "channels", pipeline: [
      { $match: { archived: false } },
      { $lookup: { from: "members", localField: "_id", foreignField: "channelId", as: "m", pipeline: [{ $group: { _id: "$role", n: { $sum: 1 } } }, { $sort: { _id: 1 } }] } },
      { $set: { roles: { $arrayToObject: { $map: { input: "$m", in: { k: "$$this._id", v: "$$this.n" } } } } } }, { $unset: "m" }] });
  }

  async tx(fn, s) {
    if (s) return fn(s);
    return this.client.withSession((ses) => ses.withTransaction(() => fn(ses), { readConcern: { level: "snapshot" }, writeConcern: { w: "majority" } }));
  }

  addUser(u) { return this.users.insertOne({ _id: this.id(), ...u, createdAt: this.now() }); }
  findUser(handle) { return this.users.findOne({ handle }); }

  async createChannel(workspaceId, slug, ownerId, extra = {}) {
    const _id = this.id();
    await this.tx(async (session) => {
      await this.channels.insertOne({ _id, workspaceId, slug, archived: false, seq: 0, memberCount: 1, pins: [], topic: null, lastAt: this.now(), ...extra }, { session });
      await this.members.insertOne({ _id: this.id(), channelId: _id, userId: ownerId, role: "owner", unread: 0, mentions: 0, lastRead: 0, muted: false }, { session });
    });
    return _id;
  }

  openDm(workspaceId, a, b) {
    const dmKey = [a, b].map(String).sort().join(":");
    return this.channels.findOneAndUpdate({ dmKey }, { $setOnInsert: { _id: this.id(), workspaceId, slug: "dm-" + dmKey, archived: false, seq: 0, memberCount: 2, pins: [], lastAt: this.now() } }, { upsert: true, returnDocument: "after" });
  }

  async join(channelId, userIds, role = "member") {
    const r = await this.members.bulkWrite(userIds.map((userId) => ({ updateOne: { filter: { channelId, userId }, upsert: true,
      update: [{ $set: { _id: { $ifNull: ["$_id", this.id()] }, role: { $ifNull: ["$role", role] }, unread: { $ifNull: ["$unread", 0] }, mentions: { $ifNull: ["$mentions", 0] }, lastRead: { $ifNull: ["$lastRead", 0] }, muted: { $ifNull: ["$muted", false] } } }] } })), { ordered: false });
    await this.channels.updateOne({ _id: channelId }, [{ $set: { memberCount: { $add: ["$memberCount", r.upsertedCount] } } }]);
    return { upserted: r.upsertedCount, matched: r.matchedCount, modified: r.modifiedCount };
  }

  // One transaction: take the next number, store the message, touch the thread's root, count unread, notify.
  async post(channelId, authorId, text, { parentId, mentions = [], attachments, meta, quoteId } = {}) {
    const _id = this.id(), at = this.now(), noteIds = mentions.map(() => this.id());
    return this.tx(async (session) => {
      const ch = await this.channels.findOneAndUpdate({ _id: channelId, archived: false }, { $inc: { seq: 1 }, $max: { lastAt: at }, $set: { "last.by": authorId, "last.preview": text.slice(0, 40) } }, { session, returnDocument: "after", projection: { seq: 1, slug: 1 } });
      if (!ch) throw new Error("no such channel");
      const doc = { _id, channelId, authorId, seq: ch.seq, text, mentions, reactions: [], createdAt: at };
      if (parentId) doc.parentId = parentId;
      if (quoteId) doc.quoteId = quoteId;
      if (attachments) doc.attachments = attachments;
      if (meta) doc.meta = meta;
      await this.messages.insertOne(doc, { session });
      if (parentId) await this.messages.updateOne({ _id: parentId }, {
        $inc: { "thread.count": 1 }, $addToSet: { "thread.people": authorId }, $max: { "thread.lastAt": at },
        $push: { "thread.latest": { $each: [{ id: _id, by: authorId, seq: ch.seq }], $sort: { seq: -1 }, $slice: 3 } } }, { session });
      await this.members.updateMany({ channelId, userId: { $ne: authorId } }, [{ $set: {
        unread: { $add: ["$unread", { $cond: ["$muted", 0, 1] }] }, mentions: { $add: ["$mentions", { $cond: [{ $in: ["$userId", mentions] }, 1, 0] }] } } }], { session });
      await this.members.updateOne({ channelId, userId: authorId }, { $set: { lastRead: ch.seq, unread: 0, mentions: 0 } }, { session });
      if (mentions.length) await this.notifications.insertMany(mentions.map((userId, i) => ({ _id: noteIds[i], userId, messageId: _id, channelId, kind: "mention", read: false, at })), { session });
      return { _id, seq: ch.seq };
    });
  }

  // Put or take back a reaction. Three steps with array filters, as many applications do it.
  async react(messageId, userId, emoji) {
    const off = await this.messages.updateOne({ _id: messageId, reactions: { $elemMatch: { emoji, users: userId } } },
      { $pull: { "reactions.$[r].users": userId }, $inc: { "reactions.$[r].count": -1 } }, { arrayFilters: [{ "r.emoji": emoji, "r.users": userId }] });
    if (off.modifiedCount) { const p = await this.messages.updateOne({ _id: messageId }, { $pull: { reactions: { count: { $lte: 0 } } } }); return ["off", p.modifiedCount]; }
    const on = await this.messages.updateOne({ _id: messageId, "reactions.emoji": emoji }, { $addToSet: { "reactions.$.users": userId }, $inc: { "reactions.$.count": 1 } });
    if (on.modifiedCount) return ["on"];
    const first = await this.messages.updateOne({ _id: messageId, "reactions.emoji": { $ne: emoji } }, { $push: { reactions: { emoji, users: [userId], count: 1 } } });
    return ["first", first.modifiedCount];
  }

  // The same toggle in one step, as a pipeline.
  reactAtOnce(messageId, userId, emoji) {
    const has = { $in: [userId, { $ifNull: [{ $first: { $map: { input: { $filter: { input: "$reactions", cond: { $eq: ["$$this.emoji", emoji] } } }, in: "$$this.users" } } }, []] }] };
    return this.messages.findOneAndUpdate({ _id: messageId }, [
      { $set: { reactions: { $let: { vars: { has, known: { $in: [emoji, "$reactions.emoji"] } }, in: { $cond: ["$$known",
        { $map: { input: "$reactions", as: "r", in: { $cond: [{ $eq: ["$$r.emoji", emoji] }, { $mergeObjects: ["$$r", { users: { $cond: ["$$has", { $filter: { input: "$$r.users", cond: { $ne: ["$$this", userId] } } }, { $concatArrays: ["$$r.users", [userId]] }] } }] }, "$$r"] } } },
        { $concatArrays: ["$reactions", [{ emoji, users: [userId], count: 0 }]] }] } } } } },
      { $set: { reactions: { $filter: { input: { $map: { input: "$reactions", in: { $mergeObjects: ["$$this", { count: { $size: "$$this.users" } }] } } }, cond: { $gt: ["$$this.count", 0] } } } } },
    ], { returnDocument: "after", projection: { reactions: 1 } });
  }

  edit(messageId, authorId, text) {
    return this.messages.findOneAndUpdate({ _id: messageId, authorId, deletedAt: { $exists: false } },
      [{ $set: { edits: { $slice: [{ $concatArrays: [[{ text: "$text", at: { $ifNull: ["$editedAt", "$createdAt"] } }], { $ifNull: ["$edits", []] }] }, 5] }, text, editedAt: this.now() } }], { returnDocument: "after" });
  }

  async remove(messageId, by) {
    return this.tx(async (session) => {
      const m = await this.messages.findOneAndUpdate({ _id: messageId, deletedAt: { $exists: false } }, { $set: { text: "", deletedAt: this.now(), deletedBy: by, reactions: [] }, $unset: { attachments: "", edits: "", meta: "" } }, { session, returnDocument: "before" });
      if (!m) return null;
      const n = await this.notifications.deleteMany({ messageId }, { session });
      const p = await this.channels.updateOne({ _id: m.channelId }, { $pull: { pins: { messageId } } }, { session });
      // Those who had not read it yet have one less to read.
      const u = await this.members.updateMany({ channelId: m.channelId, lastRead: { $lt: m.seq }, unread: { $gt: 0 } }, { $inc: { unread: -1 } }, { session });
      if (m.parentId) await this.messages.updateOne({ _id: m.parentId }, { $inc: { "thread.count": -1 }, $pull: { "thread.latest": { id: messageId } } }, { session });
      return { notes: n.deletedCount, pins: p.modifiedCount, unread: u.modifiedCount };
    });
  }

  pin(channelId, messageId, by) {
    return this.channels.updateOne({ _id: channelId, "pins.messageId": { $ne: messageId }, "pins.4": { $exists: false } }, { $push: { pins: { $each: [{ messageId, by, at: this.now() }], $position: 0 } } });
  }

  async markRead(channelId, userId, seq) {
    const unread = await this.messages.countDocuments({ channelId, seq: { $gt: seq }, authorId: { $ne: userId }, deletedAt: { $exists: false } });
    const r = await this.members.findOneAndUpdate({ channelId, userId }, [{ $set: { lastRead: { $max: ["$lastRead", seq] }, unread: { $cond: [{ $gte: [seq, "$lastRead"] }, unread, "$unread"] }, mentions: 0 } }], { returnDocument: "after" });
    await this.notifications.updateMany({ userId, channelId, read: false }, { $set: { read: true }, $currentDate: {} });
    return r;
  }

  // ---- reading
  history(channelId, beforeSeq, limit = PAGE) { return this.messages.find({ channelId, ...(beforeSeq ? { seq: { $lt: beforeSeq } } : {}) }).sort({ seq: -1 }).limit(limit).toArray(); }

  around(channelId, seq, n = 5) {
    return this.messages.aggregate([
      { $match: { channelId, seq: { $lte: seq } } }, { $sort: { seq: -1 } }, { $limit: n + 1 },
      { $unionWith: { coll: "messages", pipeline: [{ $match: { channelId, seq: { $gt: seq } } }, { $sort: { seq: 1 } }, { $limit: n }] } },
      { $sort: { seq: 1 } }, { $project: { seq: 1, text: 1 } }]).toArray();
  }

  // Everybody's messages by time, page by page, where many share a time.
  byAuthor(authorId, after, limit = PAGE) {
    return this.messages.find({ authorId, ...(after ? { $or: [{ createdAt: { $lt: after.createdAt } }, { createdAt: after.createdAt, _id: { $lt: after._id } }] } : {}) }).sort({ createdAt: -1, _id: -1 }).limit(limit).project({ createdAt: 1, text: 1 }).toArray();
  }

  thread(parentId) {
    return this.messages.aggregate([{ $match: { $or: [{ _id: parentId }, { parentId }] } }, { $sort: { seq: 1 } },
      { $lookup: { from: "users", localField: "authorId", foreignField: "_id", as: "author", pipeline: [{ $project: { handle: 1, name: 1 } }] } },
      { $set: { author: { $first: "$author" }, score: { $reduce: { input: "$reactions", initialValue: 0, in: { $add: ["$$value", "$$this.count"] } } } } }]).toArray();
  }

  quoteChain(messageId) {
    return this.messages.aggregate([{ $match: { _id: messageId } },
      { $graphLookup: { from: "messages", startWith: "$quoteId", connectFromField: "quoteId", connectToField: "_id", as: "chain", depthField: "depth", maxDepth: 10, restrictSearchWithMatch: { deletedAt: { $exists: false } } } },
      { $project: { chain: { $map: { input: { $sortArray: { input: "$chain", sortBy: { depth: 1 } } }, in: { d: "$$this.depth", t: "$$this.text", s: "$$this.seq" } } } } }]).toArray();
  }

  sidebar(userId) {
    return this.members.aggregate([{ $match: { userId } },
      { $lookup: { from: "channels", localField: "channelId", foreignField: "_id", as: "c" } }, { $unwind: "$c" }, { $match: { "c.archived": false } },
      { $lookup: { from: "messages", let: { c: "$channelId", r: "$lastRead" }, as: "real", pipeline: [
        { $match: { $expr: { $and: [{ $eq: ["$channelId", "$$c"] }, { $gt: ["$seq", "$$r"] }, { $ne: ["$authorId", userId] }] }, deletedAt: { $exists: false } } }, { $count: "n" }] } },
      { $sort: { mentions: -1, "c.lastAt": -1, _id: 1 } },
      { $facet: { muted: [{ $match: { muted: true } }, { $project: { slug: "$c.slug" } }],
        list: [{ $match: { muted: false } }, { $project: { slug: "$c.slug", last: "$c.last", unread: 1, mentions: 1, real: { $ifNull: [{ $first: "$real.n" }, 0] } } }],
        total: [{ $group: { _id: null, unread: { $sum: "$unread" }, mentions: { $sum: "$mentions" }, channels: { $addToSet: "$c.slug" } } }, { $set: { channels: { $sortArray: { input: "$channels", sortBy: 1 } } } }] } }]).toArray();
  }

  search(channelId, words, { from, to, authorId } = {}) {
    return this.messages.find({ channelId, $text: { $search: words }, ...(authorId ? { authorId } : {}), ...(from ? { createdAt: { $gte: from, $lt: to } } : {}), deletedAt: { $exists: false } })
      .project({ text: 1, seq: 1, score: { $meta: "textScore" } }).sort({ score: { $meta: "textScore" }, seq: -1 }).limit(PAGE).toArray();
  }

  searchFacets(channelId, words) {
    return this.messages.aggregate([{ $match: { channelId, $text: { $search: words } } }, { $set: { score: { $meta: "textScore" } } },
      { $facet: { authors: [{ $sortByCount: "$authorId" }, { $sort: { count: -1, _id: 1 } }], days: [{ $group: { _id: { $dateTrunc: { date: "$createdAt", unit: "day" } }, n: { $sum: 1 }, best: { $max: "$score" } } }, { $sort: { _id: 1 } }],
        files: [{ $unwind: "$attachments" }, { $group: { _id: { $last: { $split: ["$attachments.name", "."] } }, bytes: { $sum: "$attachments.size" } } }, { $sort: { _id: 1 } }] } }]).toArray();
  }

  searchPlain(channelId, part) { return this.messages.find({ channelId, text: { $regex: part, $options: "i" } }).sort({ seq: 1 }).project({ text: 1, at: { $indexOfCP: [{ $toLower: "$text" }, part.toLowerCase()] } }).toArray(); }

  popular(channelId, min = 1) {
    return this.messages.aggregate([{ $match: { channelId, reactions: { $elemMatch: { count: { $gte: min } } } } }, { $unwind: { path: "$reactions", includeArrayIndex: "pos" } },
      { $group: { _id: "$reactions.emoji", total: { $sum: "$reactions.count" }, people: { $push: "$reactions.users" }, top: { $top: { sortBy: { "reactions.count": -1, seq: 1 }, output: { seq: "$seq", n: "$reactions.count", pos: "$pos" } } } } },
      { $set: { people: { $size: { $reduce: { input: "$people", initialValue: [], in: { $setUnion: ["$$value", "$$this"] } } } } } }, { $sort: { total: -1, _id: 1 } }]).toArray();
  }

  // Bursts of talk: a new one begins after a pause of 10 minutes.
  bursts(channelId) {
    return this.messages.aggregate([{ $match: { channelId } },
      { $setWindowFields: { sortBy: { seq: 1 }, output: { prev: { $shift: { output: "$createdAt", by: -1 } } } } },
      { $set: { fresh: { $cond: [{ $gt: [{ $dateDiff: { startDate: { $ifNull: ["$prev", new Date(0)] }, endDate: "$createdAt", unit: "second" } }, 600] }, 1, 0] } } },
      { $setWindowFields: { sortBy: { seq: 1 }, output: { burst: { $sum: "$fresh", window: { documents: ["unbounded", "current"] } }, pace: { $avg: "$fresh", window: { documents: [-5, 5] } }, rank: { $denseRank: {} } } } },
      { $group: { _id: "$burst", from: { $min: "$createdAt" }, to: { $max: "$createdAt" }, n: { $sum: 1 }, people: { $addToSet: "$authorId" }, pace: { $avg: "$pace" }, r: { $max: "$rank" } } },
      { $set: { people: { $size: "$people" } } }, { $sort: { _id: 1 } }]).toArray();
  }

  hours(channelId) {
    return this.messages.aggregate([{ $match: { channelId } }, { $group: { _id: { $dateTrunc: { date: "$createdAt", unit: "hour", timezone: "Asia/Kolkata" } }, n: { $sum: 1 } } }, { $project: { _id: 0, at: "$_id", n: 1 } },
      { $densify: { field: "at", range: { step: 1, unit: "hour", bounds: "full" } } }, { $fill: { sortBy: { at: 1 }, output: { n: { value: 0 } } } },
      { $setWindowFields: { sortBy: { at: 1 }, output: { smooth: { $avg: "$n", window: { range: [-3, 0], unit: "hour" } }, ema: { $expMovingAvg: { input: "$n", N: 4 } } } } }, { $sort: { at: 1 } }]).toArray();
  }

  async rollup() {
    await this.messages.aggregate([{ $group: { _id: { c: "$channelId", d: { $dateToString: { date: "$createdAt", format: "%Y-%m-%d" } } }, n: { $sum: 1 }, chars: { $sum: { $strLenCP: "$text" } }, authors: { $addToSet: "$authorId" } } },
      { $set: { authors: { $size: "$authors" } } }, { $merge: { into: "dailyStats", whenMatched: [{ $set: { n: "$$new.n", chars: "$$new.chars", authors: "$$new.authors", runs: { $add: [{ $ifNull: ["$runs", 1] }, 1] } } }], whenNotMatched: "insert" } }]).toArray();
    await this.messages.aggregate([{ $match: { deletedAt: { $exists: false } } }, { $group: { _id: "$authorId", n: { $sum: 1 }, got: { $sum: { $sum: "$reactions.count" } } } }, { $setWindowFields: { sortBy: { got: -1 }, output: { rank: { $rank: {} } } } }, { $out: "leaderboard" }]).toArray();
    return [await this.dailyStats.find().sort({ _id: 1 }).toArray(), await this.leaderboard.find().sort({ rank: 1, _id: 1 }).toArray()];
  }

  // ---- presence and live updates
  heartbeat(userId, status, ms = 30000) { return this.presence.updateOne({ _id: userId }, { $set: { status, expiresAt: new Date(Date.now() + ms) }, $inc: { beats: 1 } }, { upsert: true }); }
  watchChannel(channelId, opts = {}) {
    return this.messages.watch([{ $match: { $or: [{ "fullDocument.channelId": channelId }, { "fullDocumentBeforeChange.channelId": channelId }] } }, { $unset: ["fullDocument.meta"] }],
      { fullDocument: "whenAvailable", fullDocumentBeforeChange: "whenAvailable", ...opts });
  }
}
