// Starts, stops, kills and restarts KalkiDB or a real MongoDB 9.0.9, as a replica set of one or three members.
import { spawn, execFileSync } from "node:child_process";
import { mkdtempSync, rmSync, mkdirSync, openSync } from "node:fs";
import { tmpdir } from "node:os";
import net from "node:net";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { MongoClient } from "mongodb";

const REPO = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../../../..");
export const sleep = ms => new Promise(r => setTimeout(r, ms));
let mongod;
const command = kind => kind === "kalkidb" ? [process.env.KALKIDB ?? `${REPO}/target/release/kalkidb`, "--dashboard", "off"]
  : (mongod ??= execFileSync("python3", [`${REPO}/tests/harness/mongodb.py`, "mongod"]).toString().trim().split(" "));
export const freePort = () => new Promise(done => { const s = net.createServer().listen(0, "127.0.0.1", () => { const { port } = s.address(); s.close(() => done(port)); }); });

export class Cluster {
  constructor(kind, members = 1) { this.kind = kind; this.size = members; this.home = mkdtempSync(path.join(tmpdir(), `ticketing-${kind}-`)); this.members = []; }
  async start(extra = []) {
    for (let i = 0; i < this.size; i++) {
      const m = { port: await freePort(), dir: `${this.home}/${i}` }; mkdirSync(m.dir); this.members.push(m);
      m.args = ["--replSet", "rs", "--port", String(m.port), "--dbpath", m.dir, "--bind_ip", "127.0.0.1", "--setParameter", "enableTestCommands=1", ...extra];
      this.launch(m);
    }
    for (const m of this.members) await this.answers(m);
    const c = await this.direct(this.members[0]);
    await c.db("admin").command({ replSetInitiate: { _id: "rs", members: this.members.map((m, i) => ({ _id: i, host: `127.0.0.1:${m.port}` })), settings: { electionTimeoutMillis: 2000, heartbeatIntervalMillis: 500 } } });
    await c.close(); await this.primary();
    return this;
  }
  launch(m) {
    const [cmd, ...rest] = command(this.kind), log = openSync(`${m.dir}.log`, "a");
    m.process = spawn(cmd, [...rest, ...m.args], { stdio: ["ignore", log, log] }); m.exit = new Promise(r => m.process.once("exit", (code, sig) => { m.ended = { code, sig }; r(m.ended); })); m.ended = null;
  }
  direct(m) { return MongoClient.connect(`mongodb://127.0.0.1:${m.port}/?directConnection=true&serverSelectionTimeoutMS=3000&connectTimeoutMS=3000`); }
  async answers(m) { for (let n = 0; ; n++) try { const c = await this.direct(m); await c.db("admin").command({ ping: 1 }); await c.close(); return; } catch (e) { if (m.ended || n > 60) throw new Error(`${this.kind} did not start (${JSON.stringify(m.ended)}), log ${m.dir}.log: ${e.message}`); await sleep(100); } }
  async primary() {
    for (const until = Date.now() + 40000; Date.now() < until; await sleep(50)) for (const m of this.members) if (!m.ended && !m.frozen) try {
      const c = await this.direct(m), h = await c.db("admin").command({ hello: 1 }); await c.close(); if (h.isWritablePrimary) return m;
    } catch { }
    throw new Error("no primary");
  }
  async kill(m) { m.process.kill("SIGKILL"); await m.exit; }
  async stop(m) { m.process.kill("SIGTERM"); return m.exit; }
  async restart(m) { this.launch(m); await this.answers(m); }
  get uri() { return `mongodb://${this.members.map(m => `127.0.0.1:${m.port}`).join(",")}/?replicaSet=rs`; }
  async finish(keep = false) { for (const m of this.members) if (!m.ended) await this.kill(m); if (!keep) rmSync(this.home, { recursive: true, force: true }); }
}

// Stands between the application and one server, and cuts connections: before a request, or after the server got it and before its answer comes back.
export class Cutter {
  constructor(to, rng) { this.to = to; this.rng = rng; this.rate = 0; this.cuts = { before: 0, after: 0 }; this.pairs = new Set(); }
  async start() {
    this.server = net.createServer(a => {
      const b = net.connect(this.to, "127.0.0.1"), pair = [a, b]; this.pairs.add(pair); a.setNoDelay(true); b.setNoDelay(true);
      const end = () => { a.destroy(); b.destroy(); this.pairs.delete(pair); }; let swallow = false;
      a.on("data", d => { const r = this.rate && this.rng.float(); if (r && r < this.rate) { this.cuts.before++; end(); } else { if (r && r < 2 * this.rate) swallow = true; b.write(d); } });
      b.on("data", d => { if (swallow) { this.cuts.after++; end(); } else a.write(d); });
      for (const s of pair) { s.on("error", end); s.on("close", end); }
    });
    await new Promise(r => this.server.listen(0, "127.0.0.1", r)); this.port = this.server.address().port; return this;
  }
  stop() { this.server.close(); for (const [a, b] of this.pairs) { a.destroy(); b.destroy(); } }
}
