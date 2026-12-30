// node fill.js [copies] [only one server]: a large company, insurance_big, made from what run.js 1 left: every policy, version, booking, claim and move `copies` times.
import { connect } from "./lib.js";
import { Insurance } from "./app.js";
export async function fill(client, copies, from = "insurance_1") {
  const big = new Insurance(client, "insurance_big"), src = client.db(from); await big.create();
  for (const c of ["rates", "treaties"]) await big[c].insertMany(await src.collection(c).find().toArray());
  const re = { policies: ["_id", "of", "renewed"], versions: ["_id", "pol"], ledger: ["_id", "pol", "key"], claims: ["_id", "pol", "version"], moves: ["_id", "claim", "pol"], cessions: ["_id", "claim"], earned: ["_id", "pol"] };
  for (const [c, fields] of Object.entries(re)) {
    const docs = await src.collection(c).find({}, { promoteValues: false }).toArray();
    for (let i = 0; i < copies; i += 20) { const l = []; for (let j = i; j < Math.min(copies, i + 20); j++) for (const d of docs) { const o = { ...d }; for (const f of fields) if (typeof o[f] === "string") o[f] = o[f][0] + String(j).padStart(4, "0") + o[f].slice(1); l.push(o); } if (l.length) await big[c].insertMany(l, { ordered: false }); }
  }
  return big;
}
if (process.argv[1].endsWith("fill.js")) { for (const w of process.argv[3] ? [process.argv[3]] : ["mongodb", "kalkidb"]) { const c = await connect(w), t = Date.now(), b = await fill(c, +(process.argv[2] ?? 100)); console.log(w, await b.versions.countDocuments(), "versions,", await b.claims.countDocuments(), "claims,", Date.now() - t, "ms"); await c.close(); } }
