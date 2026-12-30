// Sales reports, as pipelines so that a test can also run them with a client that keeps the number types.
import { Decimal128 } from "mongodb";
const sold = { status: { $nin: ["cancelled", "refunded"] } };
export const reports = (from, to, tz = "Asia/Kolkata") => ({
  daily: ["orders", [
    { $match: { ...sold, placedAt: { $gte: from, $lt: to } } },
    { $group: { _id: { $dateTrunc: { date: "$placedAt", unit: "day", timezone: tz } }, orders: { $sum: 1 }, revenue: { $sum: "$total" }, average: { $avg: "$total" }, buyers: { $addToSet: "$customer" } } },
    { $set: { buyers: { $size: "$buyers" } } }, { $sort: { _id: 1 } }]],
  filledWeek: ["orders", [
    { $match: { ...sold, placedAt: { $gte: from, $lt: to } } },
    { $group: { _id: { $dateTrunc: { date: "$placedAt", unit: "week", startOfWeek: "monday", timezone: tz } }, revenue: { $sum: "$total" } } },
    { $project: { _id: 0, week: "$_id", revenue: 1 } },
    { $densify: { field: "week", range: { step: 1, unit: "week", bounds: "full" } } },
    { $fill: { sortBy: { week: 1 }, output: { revenue: { value: 0 } } } }]],
  movingAverage: ["orders", [
    { $match: sold },
    { $group: { _id: { $dateToString: { date: "$placedAt", format: "%Y-%m-%d", timezone: tz } }, revenue: { $sum: "$total" } } },
    { $setWindowFields: { sortBy: { _id: 1 }, output: { avg7: { $avg: "$revenue", window: { documents: [-6, 0] } }, soFar: { $sum: "$revenue", window: { documents: ["unbounded", "current"] } }, rank: { $documentNumber: {} } } } }]],
  topProducts: ["orders", [
    { $match: sold }, { $unwind: "$items" },
    { $group: { _id: { category: "$items.category", sku: "$items.sku" }, units: { $sum: "$items.qty" }, revenue: { $sum: { $multiply: ["$items.qty", "$items.price"] } } } },
    { $sort: { revenue: -1, _id: 1 } },
    { $group: { _id: "$_id.category", top: { $firstN: { n: 3, input: { sku: "$_id.sku", units: "$units", revenue: "$revenue" } } }, revenue: { $sum: "$revenue" } } },
    { $sort: { revenue: -1, _id: 1 } }]],
  segments: ["orders", [
    { $match: sold },
    { $group: { _id: "$customer", spent: { $sum: "$total" }, orders: { $sum: 1 }, first: { $min: "$placedAt" }, last: { $max: "$placedAt" } } },
    { $set: { segment: { $switch: { branches: [{ case: { $gte: ["$spent", 5000] }, then: "gold" }, { case: { $gte: ["$orders", 3] }, then: "regular" }], default: "new" } }, days: { $dateDiff: { startDate: "$first", endDate: "$last", unit: "day", timezone: tz } } } },
    { $group: { _id: "$segment", customers: { $sum: 1 }, spent: { $sum: "$spent" }, days: { $avg: "$days" }, median: { $median: { input: "$orders", method: "approximate" } } } },
    { $sort: { _id: 1 } }]],
  boughtTogether: ["orders", [
    { $match: { "items.1": { $exists: true } } },
    { $project: { a: "$items.sku", b: "$items.sku" } }, { $unwind: "$a" }, { $unwind: "$b" }, { $match: { $expr: { $lt: ["$a", "$b"] } } },
    { $group: { _id: { a: "$a", b: "$b" }, n: { $sum: 1 } } }, { $sort: { n: -1, _id: 1 } }, { $limit: 25 }]],
  cohorts: ["orders", [
    { $group: { _id: "$customer", first: { $min: "$placedAt" }, all: { $push: "$placedAt" } } }, { $unwind: "$all" },
    { $group: { _id: { cohort: { $dateToString: { date: "$first", format: "%Y-%m" } }, month: { $dateDiff: { startDate: "$first", endDate: "$all", unit: "month" } } }, who: { $addToSet: "$_id" } } },
    { $project: { n: { $size: "$who" } } }, { $sort: { _id: 1 } }]],
  statusByMonth: ["orders", [
    { $group: { _id: { m: { $month: { date: "$placedAt", timezone: tz } }, s: "$status" }, n: { $sum: 1 } } }, { $sort: { _id: 1 } },
    { $group: { _id: "$_id.m", by: { $push: { k: "$_id.s", v: "$n" } } } }, { $replaceWith: { m: "$_id", by: { $arrayToObject: "$by" } } }, { $sort: { m: 1 } }]],
  buyersByMonth: ["orders", [
    { $group: { _id: { month: { $dateTrunc: { date: "$placedAt", unit: "month" } }, customer: "$customer" } } },
    { $group: { _id: "$_id.month", n: { $sum: 1 } } }, { $sort: { _id: 1 } }]],
  itemSizes: ["orders", [
    { $unwind: "$items" }, { $group: { _id: "$items.qty", n: { $sum: 1 }, dearest: { $max: "$items.price" }, cheapest: { $min: "$items.price" }, avg: { $avg: "$items.price" } } }, { $sort: { _id: 1 } }]],
  deliveryHours: ["orders", [
    { $match: { status: "delivered" } },
    { $set: { done: { $first: { $filter: { input: "$history", cond: { $eq: ["$$this.status", "delivered"] } } } } } },
    { $group: { _id: { $dayOfWeek: "$placedAt" }, h: { $avg: { $dateDiff: { startDate: "$placedAt", endDate: "$done.at", unit: "hour" } } }, worst: { $top: { sortBy: { "done.at": -1, _id: 1 }, output: "$number" } } } }, { $sort: { _id: 1 } }]],
  neverSold: ["products", [
    { $match: { status: "active" } }, { $lookup: { from: "orders", localField: "sku", foreignField: "items.sku", as: "o" } }, { $match: { o: [] } },
    { $group: { _id: "$category", n: { $sum: 1 }, value: { $sum: { $multiply: ["$price", { $sum: "$variants.stock" }] } } } }, { $sort: { _id: 1 } }]],
  lowStock: ["shop_window", [{ $match: { available: { $lt: 5 } } }, { $sort: { available: 1, sku: 1 } }, { $limit: 50 }]],
  priceSpread: ["products", [{ $bucketAuto: { groupBy: "$price", buckets: 6, output: { n: { $sum: 1 }, dev: { $stdDevPop: { $toDouble: "$price" } } } } }]],
  priceSpreadBig: ["products", [{ $match: { price: { $gt: Decimal128.fromString("100") } } }, { $sortByCount: "$category" }, { $sort: { count: -1, _id: 1 } }]],
});
