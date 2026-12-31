// player.mjs [seed] [rounds]: a player that asks for byte ranges, as a web server with the official Node.js driver answers them ("Range: bytes=a-b"),
// many at once, some given up half way. Both servers must give the bytes of the original, the same errors and close all cursors.
import { MongoClient, GridFSBucket, ObjectId } from "mongodb";
import { createHash } from "node:crypto";
const [seed = 1, rounds = 300] = process.argv.slice(2).map(Number);
const uris = { mongodb: process.env.MONGODB ?? "mongodb://127.0.0.1:27131/?directConnection=true", kalkidb: process.env.KALKIDB_URI ?? "mongodb://127.0.0.1:27231/?directConnection=true" };
const random = (s) => () => { s = (s + 0x6d2b79f5) | 0; let t = Math.imul(s ^ (s >>> 15), 1 | s); t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t; return ((t ^ (t >>> 14)) >>> 0) / 4294967296; };
const md5 = (b) => createHash("md5").update(b).digest("hex");
const results = {};
for (const [name, uri] of Object.entries(uris)) {
  const r = random(seed), int = (a, b) => a + Math.floor(r() * (b - a + 1)), c = await new MongoClient(uri, { maxPoolSize: 30 }).connect(), db = c.db("vs_player"), out = [];
  await db.dropDatabase();
  const files = [];
  for (let i = 0; i < 12; i++) {
    const size = [0, 1, 1000, 261120, 261121, 5_000_000][i] ?? int(1, 3_000_000), cs = [261120, 65536, 1000][i % 3 && size > 400_000 ? 1 : i % 3], d = Buffer.alloc(size);
    for (let j = 0; j < size; j++) d[j] = (j * 31 + (j >> 8) * 7 + i) & 255;
    const id = new ObjectId(String(i).padStart(24, "0"));
    await new Promise((ok, no) => { const u = new GridFSBucket(db, { chunkSizeBytes: cs }).openUploadStreamWithId(id, `v${i % 5}`, { metadata: { i } }); u.on("finish", ok).on("error", no); for (let j = 0; j < size; j += 70_000) u.write(d.subarray(j, j + 70_000)); u.end(); });
    files.push([id, d, `v${i % 5}`]);
  }
  const bucket = new GridFSBucket(db), read = (s, stopAt) => new Promise((ok) => {
    const parts = []; let n = 0;
    s.on("data", (b) => { parts.push(b); n += b.length; if (stopAt && n >= stopAt) { s.abort().then(() => ok(["given up", n >= stopAt]), (e) => ok(["abort", e.message])); } }).on("end", () => ok(Buffer.concat(parts))).on("error", (e) => ok(["error", e.name, e.code ?? "", e.message.slice(0, 150)]));
  });
  for (let k = 0; k < rounds; k++) {
    const jobs = [];
    for (let j = int(1, 12); j; j--) {
      const [id, d, fn] = files[int(0, files.length - 1)], a = r() < 0.2 ? int(0, d.length + 5) : int(0, Math.max(0, d.length - 1)), b = r() < 0.15 ? int(0, d.length + 5) : Math.min(d.length, a + int(0, 600_000)), give = r() < 0.15 ? int(1, 50_000) : 0, by = r() < 0.2;
      jobs.push((async () => {
        let got; try { got = await read(by ? bucket.openDownloadStreamByName(fn, { start: a, end: b, revision: 0 }) : bucket.openDownloadStream(id, { start: a, end: b }), give); } catch (e) { got = ["throws", e.message]; }
        if (Buffer.isBuffer(got)) { if (!by && b > 0 && !got.equals(d.subarray(a, b))) console.log("WRONG BYTES", name, String(id), a, b, d.length, got.length); return [a, b, got.length, md5(got)]; }
        return [a, b, ...got];
      })());
    }
    out.push(...(await Promise.all(jobs)));
  }
  await new Promise((ok) => setTimeout(ok, 300));
  out.push(["cursors left open", (await db.admin().command({ serverStatus: 1 })).metrics.cursor.open.total > 5]);
  results[name] = out; await c.close();
}
let bad = 0;
results.mongodb.forEach((x, i) => { const y = results.kalkidb[i]; if (JSON.stringify(x) !== JSON.stringify(y) && ++bad < 6) console.log("differs", JSON.stringify(x), JSON.stringify(y)); });
console.log(`${results.mongodb.length} ranges, ${bad} differ, ${results.mongodb.filter((x) => typeof x[2] === "string").length} errors or given up`);
