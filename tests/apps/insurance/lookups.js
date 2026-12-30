// node lookups.js: a $lookup whose pipeline uses nothing of the outer document, with and without a variable in `let` that nobody reads. Needs fill.js.
import { connect, dec } from "./lib.js";
for (const w of ["mongodb", "kalkidb"]) { const c = await connect(w), p = c.db("insurance_big").collection("policies");
  for (const from of ["inforce_motor", "versions"]) for (const [name, lets] of [["no let", {}], ["let, not used", { let: { p: "$_id" } }], ["let of a constant, used", { let: { p: dec(1800) }, used: 1 }]]) { const o = [];
    for (const n of [1, 25, 200]) { const { used, ...l } = lets, t = [], q = [{ $sort: { _id: 1 } }, { $limit: n }, { $lookup: { from, ...l, pipeline: [{ $match: used ? { $expr: { $gte: ["$annual", "$$p"] } } : { annual: { $gte: dec(1800) } } }, { $sort: { annual: 1, _id: 1 } }, { $limit: 2 }, { $project: { annual: 1 } }], as: "l" } }];
      for (let i = 0; i < 5; i++) { const s = performance.now(); await p.aggregate(q).toArray(); t.push(performance.now() - s); } o.push(t.sort((a, b) => a - b)[2].toFixed(0)); }
    console.log(w.padEnd(8), from.padEnd(14), name.padEnd(24), `${o.join(" / ")} ms for 1 / 25 / 200 policies`); } await c.close(); }
