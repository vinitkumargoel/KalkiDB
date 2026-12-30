// The rules of the box office, looked at from all sides once everything is quiet. Returns what is broken.
import { ObjectId } from "mongodb";
import { DB } from "./schema.mjs";
export async function check(client, cluster, got, charges) {
  const db = client.db(DB), bad = [], all = (c, p, o) => db.collection(c).aggregate(p, o).toArray(), none = async (what, list) => { const l = await list; if (l.length) bad.push(`${what}: ${l.length}, such as ${JSON.stringify(l[0])}`); };
  for (const [what, set, c, ok] of [["confirmed hold lost", got.held, "holds"], ["confirmed order lost", got.ordered, "orders"], ["order seen as paid is not", got.paid, "orders", ["paid", "refunding", "refunded"]], ["confirmed refund lost", got.refund, "orders", ["refunding", "refunded"]]]) {
    const found = new Map((await db.collection(c).find({}, { projection: { status: 1 } }).toArray()).map(d => [String(d._id), d.status]));
    const lost = [...set].filter(id => !found.has(id) || ok && !ok.includes(found.get(id))); if (lost.length) bad.push(`${what}: ${lost.length}, such as ${lost[0]} (${found.get(lost[0])})`);
  }
  for (const [id, to] of got.passed) { const t = await db.collection("tickets").findOne({ _id: new ObjectId(id) }); if (t?.owner.id !== to || t.passed.length !== 1) bad.push(`ticket ${id} was passed on to ${to}: ${JSON.stringify(t)}`); }
  await none("inventory does not add up", all("inventory", [{ $match: { $expr: { $ne: ["$capacity", { $add: ["$available", "$held", "$sold"] }] } } }]));
  await none("inventory is not what the seats say", all("inventory", [{ $match: { standing: false } }, { $lookup: { from: "seats", let: { e: "$eventId", s: "$section" }, pipeline: [{ $match: { $expr: { $and: [{ $eq: ["$eventId", "$$e"] }, { $eq: ["$section", "$$s"] }] } } }, { $group: { _id: "$status", n: { $sum: 1 } } }], as: "c" } },
    { $set: { c: { $arrayToObject: { $map: { input: "$c", in: { k: "$$this._id", v: "$$this.n" } } } } } }, { $match: { $expr: { $or: ["available", "held", "sold"].map(s => ({ $ne: [`$${s}`, { $ifNull: [`$c.${s}`, 0] }] })) } } }]));
  await none("something still held after the end", all("inventory", [{ $match: { held: { $gt: 0 } } }]));
  await none("a seat with two valid tickets", all("tickets", [{ $match: { valid: true, seatId: { $exists: true } } }, { $group: { _id: "$seatId", n: { $sum: 1 } } }, { $match: { n: { $gt: 1 } } }]));
  await none("a sold seat without a valid ticket", all("seats", [{ $match: { status: "sold" } }, { $lookup: { from: "tickets", localField: "_id", foreignField: "seatId", pipeline: [{ $match: { valid: true } }], as: "t" } }, { $match: { t: { $size: 0 } } }]));
  await none("tickets of an order are not what was bought", all("orders", [{ $lookup: { from: "tickets", localField: "_id", foreignField: "orderId", as: "t" } }, { $match: { $expr: { $ne: [{ $size: { $filter: { input: "$t", cond: "$$this.valid" } } }, { $cond: [{ $eq: ["$status", "paid"] }, { $sum: "$lines.n" }, 0] }] } } }]));
  await none("orders stuck", all("orders", [{ $match: { status: { $in: ["pending", "refunding"] } } }]));
  await none("orders of one checkout", all("orders", [{ $group: { _id: "$idem", n: { $sum: 1 } } }, { $match: { n: { $gt: 1 } } }]));
  await none("a promo used too often", all("promos", [{ $match: { $expr: { $or: [{ $gt: ["$used", "$max"] }, { $ne: ["$used", { $size: "$users" }] }] } } }]));
  await none("places in the queue given twice", all("queue", [{ $group: { _id: { e: "$eventId", p: "$pos" }, n: { $sum: 1 } } }, { $match: { n: { $gt: 1 } } }]));
  await none("ledger not balanced", all("ledger", [{ $group: { _id: { o: "$orderId", k: "$kind" }, s: { $sum: "$amount" }, n: { $sum: 1 } } }, { $match: { $or: [{ n: { $ne: 2 } }, { $expr: { $ne: ["$s", 0] } }] } }]));
  await none("orders without exactly one mail", all("orders", [{ $match: { status: { $in: ["paid", "refunded"] } } }, { $lookup: { from: "mails", localField: "_id", foreignField: "orderId", as: "m" } }, { $match: { $expr: { $ne: [{ $size: "$m" }, { $cond: [{ $eq: ["$status", "paid"] }, 1, 2] }] } } }]));
  const pays = await db.collection("payments").find().toArray(), theirs = [...charges.values()].filter(c => c.state === "ok");
  const mine = new Map(pays.map(p => [p.ref, p])); for (const c of theirs) { const p = mine.get(c.ref); mine.delete(c.ref); if (!p || String(p.orderId) !== c.order || String(p.amount) !== c.amount) bad.push(`charge ${JSON.stringify(c)} is ${JSON.stringify(p)} in the database`); } if (mine.size) bad.push(`${mine.size} payments the payment company does not know`);
  const primary = await cluster.primary(); await new Promise(r => setTimeout(r, 1500));
  const sums = [];
  for (const m of cluster.members) {
    const c = await cluster.direct(m), d = c.db(DB); sums.push(JSON.stringify(Object.entries((await d.command({ dbHash: 1 })).collections).filter(([n]) => n !== "audit").sort()));
    for (const { name, type } of await d.listCollections().toArray()) {
      if (name.startsWith("system.") || type === "view") continue;
      if (m === primary || true) { const r = await d.command({ validate: name, full: true }); if (!r.valid) bad.push(`validate ${name} on ${m.port}: ${JSON.stringify([r.errors, r.warnings])}`); }
      const all = (await d.collection(name).find({}, { hint: { $natural: 1 }, readPreference: "primaryPreferred" }).toArray()).length;
      for (const i of await d.collection(name).indexes()) if (!i.sparse && !i.partialFilterExpression) { const n = (await d.collection(name).find({}, { hint: i.name, readPreference: "primaryPreferred" }).toArray()).length; if (n !== all) bad.push(`${name}: ${all} documents, ${n} by index ${i.name}`); }
    }
    await c.close();
  }
  if (new Set(sums).size > 1) bad.push(`members differ: ${sums.join(" | ")}`);
  return bad;
}
