// What the bank's staff and customers look at. Each returns plain documents, in an order that is fixed.
import { Decimal128 } from "mongodb";
export const reports = {
  statement: (b, { accountId, from, to }) => b.entries.aggregate([
    { $match: { accountId, at: { $gte: from, $lt: to } } },
    { $setWindowFields: { partitionBy: "$accountId", sortBy: { seq: 1 }, output: { running: { $sum: "$amount", window: { documents: ["unbounded", "current"] } }, previous: { $shift: { output: "$balance", by: -1, default: null } }, average: { $avg: "$amount", window: { documents: [-4, 0] } } } } },
    { $lookup: { from: "journals", localField: "journalId", foreignField: "_id", as: "j", pipeline: [{ $project: { memo: 1, others: { $filter: { input: "$lines", cond: { $ne: ["$$this.accountId", accountId] } } } } }] } },
    { $set: { j: { $first: "$j" } } }, { $sort: { seq: 1 } },
    { $facet: { lines: [{ $limit: 200 }], totals: [{ $group: { _id: { $cond: [{ $gte: ["$amount", 0] }, "credit", "debit"] }, sum: { $sum: "$amount" }, n: { $sum: 1 }, avg: { $avg: "$amount" } } }, { $sort: { _id: 1 } }] } },
  ]).toArray(),
  trialBalance: (b) => b.entries.aggregate([{ $group: { _id: "$currency", total: { $sum: "$amount" }, debits: { $sum: { $cond: [{ $lt: ["$amount", 0] }, "$amount", 0] } }, n: { $sum: 1 } } }, { $sort: { _id: 1 } }]).toArray(),
  /** Accounts whose balance is not the sum of their entries, or whose entries have a gap. Must be empty. */
  reconcile: (b, _, options) => b.accounts.aggregate([
    { $lookup: { from: "entries", localField: "_id", foreignField: "accountId", as: "e", pipeline: [{ $sort: { seq: 1 } }, { $group: { _id: null, sum: { $sum: "$amount" }, n: { $sum: 1 }, last: { $last: "$balance" }, top: { $max: "$seq" } } }] } },
    { $lookup: { from: "holds", let: { a: "$_id" }, pipeline: [{ $match: { $expr: { $and: [{ $eq: ["$accountId", "$$a"] }, { $eq: ["$status", "open"] }] } } }, { $group: { _id: null, sum: { $sum: "$amount" } } }], as: "h" } },
    { $set: { e: { $first: "$e" }, h: { $ifNull: [{ $first: "$h.sum" }, 0] } } },
    { $match: { $expr: { $or: [{ $ne: ["$balance", { $ifNull: ["$e.sum", 0] }] }, { $ne: ["$seq", { $ifNull: ["$e.n", 0] }] }, { $ne: ["$seq", { $ifNull: ["$e.top", 0] }] }, { $ne: ["$held", "$h"] }, { $lt: ["$held", 0] }] } } },
    { $sort: { _id: 1 } },
  ], options).toArray(),
  unbalancedJournals: (b, _, options) => b.journals.aggregate([
    { $lookup: { from: "entries", localField: "_id", foreignField: "journalId", as: "e" } },
    { $unwind: "$e" }, { $group: { _id: { j: "$_id", c: "$e.currency" }, sum: { $sum: "$e.amount" }, n: { $sum: 1 }, lines: { $first: { $size: "$lines" } } } },
    { $group: { _id: "$_id.j", n: { $sum: "$n" }, lines: { $first: "$lines" }, off: { $sum: { $cond: [{ $ne: ["$sum", 0] }, 1, 0] } } } },
    { $match: { $or: [{ off: { $gt: 0 } }, { $expr: { $ne: ["$n", "$lines"] } }] } }, { $sort: { _id: 1 } },
  ], options).toArray(),
  velocity: (b) => b.entries.aggregate([
    { $match: { amount: { $lt: 0 }, accountId: { $not: /^house/ } } },
    { $setWindowFields: { partitionBy: "$accountId", sortBy: { at: 1 }, output: { hour: { $sum: "$amount", window: { range: [-1, "current"], unit: "hour" } }, n: { $sum: 1, window: { range: [-1, "current"], unit: "hour" } }, rank: { $denseRank: {} }, smooth: { $expMovingAvg: { input: "$amount", N: 3 } }, sd: { $stdDevPop: { $toDouble: "$amount" }, window: { documents: [-9, 0] } } } } },
    { $match: { n: { $gte: 2 } } }, { $sort: { hour: 1, _id: 1 } }, { $limit: 100 }, { $project: { hour: 1, n: 1, rank: 1, smooth: 1, sd: { $round: ["$sd", 6] } } },
  ]).toArray(),
  counterparties: (b, { accountId }) => b.journals.aggregate([
    { $match: { "lines.accountId": accountId } }, { $unwind: "$lines" }, { $match: { "lines.accountId": { $ne: accountId } } },
    { $group: { _id: "$lines.accountId", total: { $sum: { $abs: "$lines.amount" } }, n: { $sum: 1 }, types: { $addToSet: "$type" }, last: { $max: "$at" } } },
    { $set: { types: { $sortArray: { input: "$types", sortBy: 1 } } } }, { $sort: { total: -1, _id: 1 } }, { $limit: 10 },
  ]).toArray(),
  bands: (b) => b.accounts.aggregate([{ $match: { kind: { $ne: "house" } } }, { $bucket: { groupBy: "$balance", boundaries: [-1e9, 0, Decimal128.fromString("100.00"), 1000, 10000, 1e12].map((x) => x instanceof Decimal128 ? x : Decimal128.fromString(String(x))), default: "other", output: { n: { $sum: 1 }, sum: { $sum: "$balance" }, currencies: { $addToSet: "$currency" } } } }, { $set: { currencies: { $sortArray: { input: "$currencies", sortBy: 1 } } } }, { $sort: { _id: 1 } }]).toArray(),
  daily: (b) => b.entries.aggregate([
    { $group: { _id: { day: { $dateTrunc: { date: "$at", unit: "day", timezone: "Asia/Kolkata" } }, currency: "$currency" }, volume: { $sum: { $abs: "$amount" } }, n: { $sum: 1 }, median: { $median: { input: { $toDouble: "$amount" }, method: "approximate" } } } },
    { $group: { _id: "$_id.currency", days: { $push: { day: "$_id.day", volume: "$volume", n: "$n", median: "$median" } } } }, { $set: { days: { $sortArray: { input: "$days", sortBy: { day: 1 } } } } }, { $sort: { _id: 1 } },
  ]).toArray(),
  gaps: (b) => b.entries.aggregate([
    { $match: { accountId: /^acc/ } }, { $sort: { accountId: 1, seq: 1 } }, { $group: { _id: { a: "$accountId", day: { $dateTrunc: { date: "$at", unit: "day" } } }, close: { $last: "$balance" } } }, { $project: { _id: 0, a: "$_id.a", day: "$_id.day", close: 1 } },
    { $densify: { field: "day", partitionByFields: ["a"], range: { step: 1, unit: "day", bounds: "full" } } }, { $fill: { partitionBy: "$a", sortBy: { day: 1 }, output: { close: { method: "locf" } } } }, { $sort: { a: 1, day: 1 } }, { $limit: 300 },
  ]).toArray(),
  search: (b, { name, skip = 0 }) => b.customers.aggregate([
    { $match: { name } }, { $lookup: { from: "accounts", localField: "_id", foreignField: "customerId", as: "accounts" } },
    { $project: { name: 1, accounts: { $map: { input: { $sortArray: { input: "$accounts", sortBy: { number: 1 } } }, as: "a", in: { number: "$$a.number", balance: { $concat: ["$$a.currency", " ", { $toString: "$$a.balance" }] } } } } } }, { $sort: { name: 1, _id: 1 } }, { $skip: skip }, { $limit: 5 },
  ], { collation: { locale: "en", strength: 1 } }).toArray(),
  richest: (b) => b.accounts.find({ status: "active", balance: { $gt: 0 } }).sort({ balance: -1, _id: 1 }).limit(20).toArray(),
};
