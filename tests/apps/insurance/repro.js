// node repro.js: each difference that was found, alone. Both servers of servers.sh must run.
import { connect, attempt, dec, day, Double, text } from "./lib.js";
const cs = [await connect("mongodb", { promoteValues: false }), await connect("kalkidb", { promoteValues: false })];
const f = (x) => new Double(x);
const cases = {
  "1. A constant and a field that are equal: an update with a pipeline stores the other one of the two": async (d) => {
    const one = { _id: 1, zero: dec("0.00"), list: [1], x: f(0.3) }, out = {};
    const pipe = [{ $set: { max: { $max: [0, "$zero"] }, min: { $min: [dec("0"), "$zero"] }, union: { $setUnion: [[dec("1.0")], "$list"] }, both: { $setIntersection: [[dec("1.0")], "$list"] }, sum: { $sum: [f(0.1), "$x", f(0.2)] } } }, { $project: { zero: 0, list: 0, x: 0 } }];
    const c = d.collection("one"), fresh = async () => { await c.deleteMany({}); await c.insertOne(one); };
    await fresh(); await c.updateOne({}, pipe); out.updateOne = await c.findOne();
    await fresh(); out.findOneAndUpdate = await c.findOneAndUpdate({}, pipe, { returnDocument: "after" });
    await fresh(); await c.aggregate([{ $merge: { into: "one", whenMatched: pipe } }]).toArray(); out["$merge"] = await c.findOne();
    await fresh(); out["aggregate (the same on both)"] = (await c.aggregate(pipe).toArray())[0]; return out;
  },
  "1b. The same in the claims system: a reserve that is set to 0": async (d) => {
    const c = d.collection("claims"); await c.insertOne({ _id: 1, limit: dec("5000.00"), paid: dec("5000.00"), reserve: dec("10") });
    await c.updateOne({ _id: 1 }, [{ $set: { reserve: { $max: [dec("0"), { $subtract: ["$limit", "$paid"] }] } } }]); return (await c.findOne()).reserve;
  },
  "2. A window over months, two days whose window ends on the same shorter month's last day (documents in each window. By the calendar: 4 2 3 2 1)": async (d) => {
    await d.collection("w").insertMany(["2023-01-30T20:00:00Z", "2023-01-31T08:00:00Z", "2023-02-28T07:00:00Z", "2023-02-28T12:00:00Z", "2023-02-28T21:00:00Z"].map((x, _id) => ({ _id, t: day(x) })));
    return (await d.collection("w").aggregate([{ $setWindowFields: { sortBy: { t: 1 }, output: { n: { $sum: 1, window: { range: [0, 1], unit: "month" } } } } }]).toArray()).map((x) => +x.n);
  },
  "3. A value that no window reaches is never worked out, so its error is not reported": async (d) => { await d.collection("e").insertMany([{ _id: 1, v: 5 }, { _id: 2, v: 6 }]); return d.collection("e").aggregate([{ $setWindowFields: { sortBy: { _id: 1 }, output: { x: { $sum: { $first: "$v" }, window: { documents: [5, 6] } } } } }]).toArray(); },
  "4. The sign of a zero that $multiply makes of whole numbers and a double": async (d) => { await d.collection("z").insertOne({ _id: 1, i: 0, n: -4, d: f(-3.5) }); return (await d.collection("z").aggregate([{ $project: { _id: 0, a: { $multiply: ["$i", "$n", "$d"] }, b: { $multiply: ["$i", "$n", f(4)] } } }]).toArray())[0]; },
};
let differ = 0;
for (const [name, run] of Object.entries(cases)) {
  const o = []; for (const c of cs) { const d = c.db("insurance_repro"); await d.dropDatabase(); o.push(await attempt(() => run(d))); await d.dropDatabase(); }
  const same = text(o[0]) === text(o[1]); differ += !same; console.log(`${same ? "same     " : "DIFFERENT"} ${name}`);
  const lines = (v) => (v.ok && !Array.isArray(v.ok) && v.ok.updateOne ? Object.entries(v.ok).map(([k, x]) => `\n                ${k}: ${text(x)}`).join("") : text(v.err ? { code: v.err.code, msg: v.err.msg } : v.ok));
  console.log("       MongoDB  " + lines(o[0]) + "\n       KalkiDB  " + lines(o[1]));
}
process.exit(differ ? 1 : 0);
