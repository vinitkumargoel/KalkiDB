// The application. It does not know which server it talks to. Every result that is shown in an order has a full sort, so both servers must give the same.
import { BSON } from "mongodb";
import { T0 } from "./seed.mjs";
const DAY = 86400e3, PUBLIC = { visibility: "public", deletedAt: null };

export class SocialApp {
  constructor({ db, client }) { this.db = db; this.client = client; for (const n of ["users", "follows", "posts", "likes", "comments", "handles", "public_posts", "timelines", "notifications", "trends", "sessions"]) this[n] = db.collection(n); }
  agg(c, p, o) { return this[c].aggregate(p, { allowDiskUse: true, ...o }).toArray(); }

  // --- follower graph
  reach(user, depth, extra = {}) {
    return this.agg("users", [{ $match: { _id: user } }, { $graphLookup: { from: "follows", startWith: "$_id", connectFromField: "to", connectToField: "from", maxDepth: depth, depthField: "d", as: "net", ...extra } },
      { $unwind: "$net" }, { $group: { _id: "$net.to", hops: { $min: "$net.d" }, paths: { $sum: 1 }, w: { $sum: "$net.weight" } } }, { $sort: { hops: 1, paths: -1, _id: 1 } }, { $limit: 300 }]);
  }
  suggestions(user) {
    return this.agg("follows", [{ $match: { from: user } }, { $lookup: { from: "follows", localField: "to", foreignField: "from", as: "second", let: { me: "$from" }, pipeline: [{ $match: { $expr: { $ne: ["$to", "$$me"] } } }, { $project: { to: 1, weight: 1 } }] } },
      { $unwind: "$second" }, { $group: { _id: "$second.to", via: { $addToSet: "$to" }, weight: { $sum: { $multiply: ["$weight", "$second.weight"] } } } },
      { $lookup: { from: "follows", let: { c: "$_id" }, pipeline: [{ $match: { $expr: { $and: [{ $eq: ["$from", user] }, { $eq: ["$to", "$$c"] }] } } }], as: "already" } }, { $match: { already: { $size: 0 } } },
      { $lookup: { from: "users", localField: "_id", foreignField: "_id", as: "u" } }, { $unwind: "$u" },
      { $project: { mutual: { $size: "$via" }, via: { $sortArray: { input: "$via", sortBy: 1 } }, weight: 1, name: "$u.name", common: { $setIntersection: ["$u.interests", ["rust", "café", "ai", "日本"]] } } },
      { $sort: { mutual: -1, weight: -1, _id: 1 } }, { $limit: 25 }]);
  }
  mutuals(a, b) {
    return this.agg("follows", [{ $match: { from: { $in: [a, b] } } }, { $group: { _id: "$to", n: { $sum: 1 }, who: { $push: "$from" } } }, { $match: { n: 2 } }, { $sort: { _id: 1 } }, { $project: { n: 1 } }]);
  }
  thread(post) {
    return this.agg("comments", [{ $match: { post, parent: null } }, { $graphLookup: { from: "comments", startWith: "$_id", connectFromField: "_id", connectToField: "parent", as: "replies", depthField: "level", restrictSearchWithMatch: { votes: { $gte: -20 } } } },
      { $set: { replies: { $sortArray: { input: "$replies", sortBy: { level: 1, votes: -1, _id: 1 } } }, best: { $max: "$replies.votes" }, size: { $size: "$replies" } } }, { $sort: { size: -1, _id: 1 } }, { $limit: 20 }]);
  }
  repostChain(post) {
    return this.agg("posts", [{ $match: { _id: post } }, { $graphLookup: { from: "posts", startWith: "$repostOf", connectFromField: "repostOf", connectToField: "_id", as: "chain", depthField: "n" } },
      { $project: { chain: { $map: { input: { $sortArray: { input: "$chain", sortBy: { n: 1 } } }, in: { i: "$$this._id", n: "$$this.n", by: "$$this.author" } } } } }]);
  }

  // --- feeds
  async homeFeed(user, { before, limit = 20 } = {}) {
    const ids = (await this.follows.find({ from: user }, { projection: { to: 1, _id: 0 } }).sort({ to: 1 }).toArray()).map((f) => f.to);
    const page = before ? { $or: [{ at: { $lt: before.at } }, { at: before.at, _id: { $lt: before._id } }] } : {};
    return this.posts.find({ author: { $in: [...ids, user] }, deletedAt: null, visibility: { $ne: "private" }, ...page }).sort({ at: -1, _id: -1 }).limit(limit).project({ text: 1, author: 1, at: 1, counts: 1, "media.kind": 1 }).toArray();
  }
  rankedFeed(user, now = new Date(T0 + 60 * DAY)) {
    return this.agg("follows", [{ $match: { from: user } }, { $lookup: { from: "posts", localField: "to", foreignField: "author", as: "p", pipeline: [{ $match: PUBLIC }, { $sort: { at: -1, _id: -1 } }, { $limit: 10 }] } }, { $unwind: "$p" },
      { $set: { age: { $dateDiff: { startDate: "$p.at", endDate: now, unit: "hour" } } } },
      { $set: { rank: { $round: [{ $divide: [{ $multiply: ["$weight", { $add: [1, "$p.counts.likes", { $multiply: ["$p.counts.comments", 2] }] }] }, { $pow: [{ $add: ["$age", 2] }, 1.5] }] }, 9] } } },
      { $setWindowFields: { partitionBy: "$p.author", sortBy: { rank: -1, "p._id": 1 }, output: { nth: { $sum: 1, window: { documents: ["unbounded", "current"] } } } } }, { $match: { nth: { $lte: 3 } } },
      { $sort: { rank: -1, "p._id": 1 } }, { $limit: 30 }, { $project: { _id: "$p._id", rank: 1, nth: 1, age: 1, text: "$p.text" } }]);
  }
  mixedFeed(user, tag) {
    return this.agg("posts", [{ $match: { author: user, deletedAt: null } }, { $set: { why: "own" } }, { $unionWith: { coll: "posts", pipeline: [{ $match: { "mentions.user": user } }, { $set: { why: "mention" } }] } },
      { $unionWith: { coll: "public_posts", pipeline: [{ $match: { tags: tag, hot: { $gte: 3 } } }, { $sort: { hot: -1, _id: 1 } }, { $limit: 15 }, { $set: { why: "tag" } }] } },
      { $unionWith: { coll: "likes", pipeline: [{ $match: { user } }, { $lookup: { from: "posts", localField: "post", foreignField: "_id", as: "p" } }, { $replaceWith: { $mergeObjects: [{ $first: "$p" }, { why: "liked", likedAt: "$at" }] } }] } },
      { $group: { _id: "$_id", why: { $addToSet: "$why" }, at: { $first: "$at" }, hot: { $max: "$hot" } } }, { $set: { why: { $sortArray: { input: "$why", sortBy: -1 } } } }, { $sort: { at: -1, _id: 1 } }, { $limit: 50 }]);
  }
  async fanOut(post) {
    return this.agg("posts", [{ $match: { _id: post } }, { $lookup: { from: "follows", localField: "author", foreignField: "to", as: "f" } }, { $unwind: "$f" },
      { $project: { _id: { owner: "$f.from", post: "$_id" }, at: 1, author: 1, close: "$f.close" } }, { $merge: { into: "timelines", on: "_id", whenMatched: [{ $set: { again: { $add: [{ $ifNull: ["$again", 0] }, 1] }, close: "$$new.close" } }], whenNotMatched: "insert" } }]);
  }
  timeline(user) { return this.timelines.find({ "_id.owner": user }).sort({ at: -1, _id: 1 }).limit(50).toArray(); }

  // --- discovery
  trending(from, to, collation) {
    return this.agg("posts", [{ $match: { at: { $gte: from, $lt: to }, ...PUBLIC } }, { $unwind: "$tags" }, { $group: { _id: "$tags", posts: { $sum: 1 }, authors: { $addToSet: "$author" }, likes: { $sum: "$counts.likes" }, views: { $sum: "$counts.views" }, shares: { $avg: "$counts.shares" } } },
      { $project: { posts: 1, likes: 1, views: 1, authors: { $size: "$authors" }, shares: { $round: ["$shares", 6] } } }, { $sort: { posts: -1, likes: -1, _id: 1 } }, { $limit: 20 }], collation ? { collation } : {});
  }
  trendVelocity(from, days) {
    return this.agg("posts", [{ $match: { at: { $gte: from, $lt: new Date(+from + days * DAY) } } }, { $unwind: "$tags" }, { $group: { _id: { tag: { $toLower: "$tags" }, day: { $dateTrunc: { date: "$at", unit: "day", timezone: "Europe/Stockholm" } } }, n: { $sum: 1 }, likes: { $sum: "$counts.likes" } } },
      { $setWindowFields: { partitionBy: "$_id.tag", sortBy: { "_id.day": 1 }, output: { avg3: { $avg: "$n", window: { range: [-2, 0], unit: "day" } }, before: { $shift: { output: "$n", by: -1, default: 0 } }, total: { $sum: "$n", window: { documents: ["unbounded", "current"] } }, r: { $denseRank: {} } } } },
      { $set: { velocity: { $subtract: ["$n", "$before"] }, avg3: { $round: ["$avg3", 6] } } }, { $sort: { velocity: -1, "_id.tag": 1, "_id.day": 1 } }, { $limit: 60 }]);
  }
  explore(match) {
    return this.agg("posts", [{ $match: match }, { $facet: {
      top: [{ $sort: { "counts.likes": -1, _id: 1 } }, { $limit: 5 }, { $project: { text: 1, l: "$counts.likes" } }], langs: [{ $sortByCount: "$lang" }, { $sort: { count: -1, _id: 1 } }],
      buckets: [{ $bucket: { groupBy: "$counts.likes", boundaries: [0, 1, 5, 20, 100], default: "viral", output: { n: { $sum: 1 }, v: { $sum: "$counts.views" } } } }],
      auto: [{ $bucketAuto: { groupBy: "$counts.shares", buckets: 6, granularity: "R5" } }], auto2: [{ $bucketAuto: { groupBy: "$score", buckets: 5 } }],
      media: [{ $unwind: { path: "$media", includeArrayIndex: "i" } }, { $group: { _id: { k: "$media.kind", i: "$i" }, n: { $sum: 1 }, w: { $avg: "$media.w" }, h: { $max: "$media.h" }, alts: { $addToSet: "$media.alt" } } }, { $set: { alts: { $sortArray: { input: "$alts", sortBy: 1 } } } }, { $sort: { "_id.k": 1, "_id.i": 1 } }],
      total: [{ $count: "n" }], authors: [{ $group: { _id: "$author" } }, { $count: "n" }], pct: [{ $group: { _id: "$lang", sd: { $stdDevPop: "$counts.shares" }, top: { $topN: { n: 2, sortBy: { "counts.views": -1, _id: 1 }, output: ["$_id", "$counts.views"] } } } }, { $set: { sd: { $round: ["$sd", 6] } } }, { $sort: { _id: 1 } }] } }]);
  }
  search(q, opts = {}) { return this.posts.find({ $text: { $search: q, ...opts }, visibility: "public" }, { projection: { s: { $meta: "textScore" }, text: 1, tags: 1 } }).sort({ s: { $meta: "textScore" }, _id: 1 }).limit(20).toArray(); }

  // --- people, sorted for the language of the reader
  directory(collation, filter = {}, skip = 0) { return this.users.find(filter).collation(collation).sort({ name: 1, _id: 1 }).skip(skip).limit(60).project({ name: 1 }).toArray(); }
  byHandle(handle, strength = 2) { return this.users.find({ handle }).collation({ locale: "en", strength }).sort({ _id: 1 }).toArray(); }
  nameGroups(collation) { return this.agg("users", [{ $group: { _id: null, words: { $addToSet: { $first: { $split: ["$handle", "_"] } } } } }, { $project: { words: { $sortArray: { input: "$words", sortBy: 1 } } } }], { collation }); }

  // --- profile, analytics
  profile(user) {
    return this.agg("users", [{ $match: { _id: user } }, { $lookup: { from: "posts", localField: "_id", foreignField: "author", as: "posts", pipeline: [{ $group: { _id: "$visibility", n: { $sum: 1 }, likes: { $sum: "$counts.likes" }, last: { $max: "$at" } } }, { $sort: { _id: 1 } }] } },
      { $lookup: { from: "follows", localField: "_id", foreignField: "to", as: "followers", pipeline: [{ $count: "n" }] } }, { $lookup: { from: "likes", let: { u: "$_id" }, pipeline: [{ $match: { $expr: { $eq: ["$user", "$$u"] } } }, { $sortByCount: "$kind" }, { $sort: { _id: 1 } }], as: "gives" } },
      { $set: { followers: { $ifNull: [{ $first: "$followers.n" }, 0] }, bioLen: { $strLenCP: { $ifNull: ["$bio", ""] } }, bioBytes: { $strLenBytes: { $ifNull: ["$bio", ""] } }, up: { $toUpper: "$name" }, bio3: { $substrCP: [{ $ifNull: ["$bio", ""] }, 0, 3] } } }]);
  }
  visibleTo(user) {
    return this.agg("users", [{ $match: { "privacy.blocked": { $exists: true } } }, { $redact: { $cond: [{ $and: [{ $eq: [{ $type: "$blocked" }, "array"] }, { $in: [user, { $ifNull: ["$blocked", []] }] }] }, "$$PRUNE", "$$DESCEND"] } }, { $sort: { _id: 1 } }, { $limit: 40 }]);
  }
  engagement(unit, timezone) {
    return this.agg("likes", [{ $group: { _id: { t: { $dateTrunc: { date: "$at", unit, timezone, ...(unit === "week" ? { startOfWeek: "mon" } : {}) } }, kind: "$kind" }, n: { $sum: 1 }, users: { $addToSet: "$user" } } }, { $set: { users: { $size: "$users" } } },
      { $group: { _id: "$_id.t", kinds: { $push: { k: "$_id.kind", v: { n: "$n", u: "$users" } } }, n: { $sum: "$n" } } }, { $set: { kinds: { $arrayToObject: { $sortArray: { input: "$kinds", sortBy: { k: 1 } } } } } }, { $sort: { _id: 1 } }]);
  }
  quietDays(tag) {
    return this.agg("posts", [{ $match: { tags: tag } }, { $group: { _id: { $dateTrunc: { date: "$at", unit: "day" } }, n: { $sum: 1 } } }, { $set: { day: "$_id" } }, { $densify: { field: "day", range: { step: 1, unit: "day", bounds: [new Date(T0), new Date(T0 + 70 * DAY)] } } }, { $fill: { sortBy: { day: 1 }, output: { n: { value: 0 }, _id: { method: "locf" } } } }, { $sort: { day: 1 } }]);
  }
  influencers(n) {
    return this.agg("posts", [{ $group: { _id: "$author", posts: { $sum: 1 }, likes: { $sum: "$counts.likes" }, views: { $sum: "$counts.views" }, langs: { $addToSet: "$lang" }, last: { $max: "$at" }, tags: { $push: "$tags" } } }, { $sort: { likes: -1, _id: 1 } }, { $limit: n },
      { $lookup: { from: "users", localField: "_id", foreignField: "_id", as: "u" } }, { $set: { langs: { $sortArray: { input: "$langs", sortBy: 1 } }, u: { $first: "$u.name" }, rep: { $add: [0, { $first: "$u.reputation" }] }, repType: { $type: { $first: "$u.reputation" } }, tags: { $size: { $reduce: { input: "$tags", initialValue: [], in: { $setUnion: ["$$value", "$$this"] } } } } } }]);
  }

  // --- writes
  async like(user, post, at, session) {
    const o = { session }, _id = { p: post, u: user };
    const r = await this.likes.updateOne({ _id }, { $setOnInsert: { post, user, kind: "like", at } }, { upsert: true, ...o });
    if (r.upsertedCount) await this.posts.updateOne({ _id: post }, { $inc: { "counts.likes": 1 }, $push: { recent: { $each: [user], $slice: -5 } } }, o);
    return r.upsertedCount;
  }
  async unlike(user, post) { const r = await this.likes.deleteOne({ _id: { p: post, u: user } }); if (r.deletedCount) await this.posts.updateOne({ _id: post, "counts.likes": { $gt: 0 } }, { $inc: { "counts.likes": -1 }, $pull: { recent: user } }); return r.deletedCount; }
  async follow(from, to, at, _id) {
    const session = this.client.startSession();
    try { return await session.withTransaction(async () => {
      await this.follows.insertOne({ _id, from, to, at, close: false, weight: 1 }, { session });
      await this.users.updateOne({ _id: from }, { $inc: { "stats.following": 1 } }, { session }); return this.users.findOneAndUpdate({ _id: to }, { $inc: { "stats.followers": 1 } }, { session, returnDocument: "after", projection: { stats: 1 } });
    }); } finally { await session.endSession(); }
  }
  react(post, name) { return this.posts.findOneAndUpdate({ _id: post }, [{ $set: { reactions: { $arrayToObject: { $sortArray: { input: { $objectToArray: { $mergeObjects: ["$reactions", { $arrayToObject: [[[name, { $add: [{ $ifNull: [{ $getField: { field: name, input: "$reactions" } }, 0] }, 1] }]]] }] } }, sortBy: { v: -1, k: 1 } } } } } }, { $set: { top: { $first: { $objectToArray: "$reactions" } } } }], { returnDocument: "after", projection: { reactions: 1, top: 1 } }); }
  vote(post, option) { return this.posts.findOneAndUpdate({ _id: post, poll: { $exists: true } }, { $inc: { "poll.options.$[o].votes": 1 }, $max: { "poll.last": option } }, { arrayFilters: [{ "o.n": option }], returnDocument: "after", projection: { poll: 1 } }); }
  edit(post, text, tags) { return this.posts.findOneAndUpdate({ _id: post }, [{ $set: { history: { $slice: [{ $concatArrays: [{ $ifNull: ["$history", []] }, [{ text: "$text", tags: "$tags" }]] }, -3] }, text, tags: { $setUnion: [tags, []] } } }], { returnDocument: "after" }); }
  retag(from, to) { return this.posts.updateMany({ tags: from }, [{ $set: { tags: { $setUnion: [{ $map: { input: "$tags", in: { $cond: [{ $eq: ["$$this", from] }, to, "$$this"] } } }, []] } } }]); }
  blurMedia(kind, min) { return this.posts.updateMany({ media: { $elemMatch: { kind, w: { $gte: min } } } }, { $set: { "media.$[m].blur": true }, $inc: { "media.$[m].w": -1 } }, { arrayFilters: [{ "m.kind": kind, "m.w": { $gte: min } }] }); }
  forget(user) { return this.posts.updateMany({ "mentions.user": user }, { $pull: { mentions: { user } }, $unset: { recent: "" } }); }
  notify(rows) { return this.notifications.bulkWrite(rows.map(({ to, kind, post, by, at }) => ({ updateOne: { filter: { _id: { to, kind, post } }, update: { $addToSet: { by }, $inc: { n: 1 }, $max: { at }, $setOnInsert: { read: false } }, upsert: true } })), { ordered: false }); }
}
