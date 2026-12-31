// node seedfile.js           saves insurance_1 (made by run.js 1) to a file, from the MongoDB of servers.sh
// node seedfile.js load <server> <copies>    puts it into an empty server and makes insurance_big of it
import { readFileSync, writeFileSync, mkdirSync } from "node:fs";
import { connect, EJSON } from "./lib.js";
import { fill } from "./fill.js";
const dir = process.env.OUT ?? "/tmp/insurance/bench", f = dir + "/seed.archive.json", C = ["rates", "treaties", "policies", "versions", "ledger", "claims", "moves", "cessions", "earned"];
if (process.argv[2] === "load") {
  const c = await connect(process.argv[3], { writeConcern: { w: "majority", journal: true } }), all = EJSON.parse(readFileSync(f, "utf8"), { relaxed: false }), db = c.db("insurance_1"); for (const k of C) await db.collection(k).insertMany(all[k]);
  const from = Date.now(), b = await fill(c, +process.argv[4]), ms = Date.now() - from; let n = 0; for (const k of C) n += await b[k].estimatedDocumentCount(); console.log(JSON.stringify({ ms, documents: n })); await c.close();
} else { mkdirSync(dir, { recursive: true }); const c = await connect("mongodb", { promoteValues: false }), o = {}; for (const k of C) o[k] = await c.db("insurance_1").collection(k).find().toArray(); writeFileSync(f, EJSON.stringify(o, { relaxed: false })); await c.close(); }
