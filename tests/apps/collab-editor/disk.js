// How large the data folder gets when one large document is edited again and again, and how soon the space is free. node disk.js <kalkidb|mongodb> <snapshot|none> [members] [idle seconds]
import { execFileSync } from "node:child_process";
import { MongoClient } from "mongodb";
import { Set3, sleep } from "./env.js";
const [kind, snap = "none", members = 3, idle = 30] = process.argv.slice(2), set = new Set3(kind, (kind == "kalkidb" ? 27120 : 27220) + (snap == "none" ? 0 : 5), +members); await set.start();
const du = () => +execFileSync("docker", ["exec", set.name(0), "du", "-sm", "/data/db"]).toString().split("\t")[0], c = await MongoClient.connect(set.uri), db = c.db("disk"), t = await db.createCollection("d", { changeStreamPreAndPostImages: { enabled: true } });
await t.insertOne({ _id: 1, blocks: Array.from({ length: 5000 }, (_, i) => ({ id: i, t: Array.from({ length: 100 }, () => Math.random().toString(36).slice(2, 12)).join("") })) }, { writeConcern: { w: "majority" } });
if (snap != "none") { const s = c.startSession({ snapshot: true }); await t.findOne({ _id: 1 }, { session: s, projection: { _id: 1 } }); await s.endSession(); }
const sizes = [], t0 = Date.now(); for (let i = 0; i < 500; i++) { await t.updateOne({ _id: 1 }, { $set: { ["blocks." + i + ".t"]: "e" + i } }, { writeConcern: { w: "majority" } }); if (i % 100 == 99) sizes.push(du()); } const took = Date.now() - t0;
const after = []; for (let i = 0; i < 3; i++) { await sleep(idle * 1000 / 3); after.push(du()); }
console.log(kind, `snapshot read: ${snap}, 500 edits of 5 MB in ${took} ms; folder MB after each 100: ${sizes.join(" ")}; then idle for ${idle} s: ${after.join(" ")}`); await c.close(); set.stop(); process.exit(0);
