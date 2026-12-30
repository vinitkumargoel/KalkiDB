// Starts, kills and restarts KalkiDB or MongoDB as a replica set of one or more members, each with a directory of its own.
import { spawn, execFileSync } from "node:child_process";
import { mkdtempSync, mkdirSync, openSync, readFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import net from "node:net";
import { MongoClient } from "mongodb";

const HERE = dirname(fileURLToPath(import.meta.url));
const ROOT = resolve(HERE, "../../../..");
export const KALKIDB = process.env.KALKIDB || join(ROOT, "target/release/kalkidb");
export const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

// MONGOD names a program; without it the harness of this repository downloads MongoDB 9.0.9
let mongodCommand;
function mongod() {
  mongodCommand ??= process.env.MONGOD
    ? [process.env.MONGOD]
    : execFileSync("python3", [join(ROOT, "tests/harness/mongodb.py"), "mongod"], { encoding: "utf8" }).trim().split(" ");
  return mongodCommand;
}

const freePort = () => new Promise((ok) => {
  const s = net.createServer().listen(0, "127.0.0.1", () => { const { port } = s.address(); s.close(() => ok(port)); });
});

const running = new Set();
process.on("exit", () => { for (const m of running) m.child?.kill("SIGKILL"); });
for (const sig of ["SIGINT", "SIGTERM"]) process.on(sig, () => process.exit(1));

class Member {
  constructor(kind, port, dir, extra) { Object.assign(this, { kind, port, dir, extra }); }
  start() {
    const own = this.kind === "kalkidb" ? [KALKIDB, "--dashboard", "off"] : [...mongod(), "--bind_ip", "127.0.0.1", "--wiredTigerCacheSizeGB", "1"];
    const args = [...own, "--dbpath", join(this.dir, "data"), "--port", String(this.port), "--replSet", "bank", ...this.extra];
    const log = openSync(join(this.dir, "log"), "a");
    this.child = spawn(args[0], args.slice(1), { stdio: ["ignore", log, log] });
    this.gone = new Promise((r) => this.child.once("exit", (code, signal) => { this.ended = { code, signal }; running.delete(this); r(); }));
    this.ended = null;
    running.add(this);
  }
  async kill(signal = "SIGKILL") { this.child.kill(signal); await this.gone; }
  log() { return readFileSync(join(this.dir, "log"), "utf8"); }
}

export class Cluster {
  static async start(kind, { members = 1, extra = [], params = [] } = {}) {
    const c = new Cluster();
    c.kind = kind;
    c.home = mkdtempSync(join(tmpdir(), `bank-${kind}-`));
    c.members = [];
    for (let i = 0; i < members; i++) {
      const dir = join(c.home, String(i));
      mkdirSync(join(dir, "data"), { recursive: true });
      const m = new Member(kind, await freePort(), dir, [...extra, ...params.flatMap((p) => ["--setParameter", p])]);
      m.start();
      c.members.push(m);
    }
    for (const m of c.members) await c.reach(m);
    const one = new MongoClient(`mongodb://127.0.0.1:${c.members[0].port}/?directConnection=true`);
    await one.db("admin").command({ replSetInitiate: { _id: "bank", members: c.members.map((m, i) => ({ _id: i, host: `127.0.0.1:${m.port}` })), settings: { heartbeatIntervalMillis: 500, electionTimeoutMillis: 2000 } } });
    await one.close();
    await c.writable();
    return c;
  }
  get url() { return `mongodb://${this.members.map((m) => `127.0.0.1:${m.port}`).join(",")}/?replicaSet=bank`; }
  async reach(m, ms = 60000) {
    for (const end = Date.now() + ms; ;) {
      const c = new MongoClient(`mongodb://127.0.0.1:${m.port}/?directConnection=true`, { serverSelectionTimeoutMS: 500 });
      try { return await c.db("admin").command({ hello: 1 }); }
      catch (e) { if (m.ended || Date.now() > end) throw new Error(`${this.kind} does not answer: ${e.message}\n${m.log().slice(-2000)}`); await sleep(50); }
      finally { await c.close(); }
    }
  }
  /** Waits for a primary and returns its member. */
  async writable(ms = 60000) {
    for (const end = Date.now() + ms; Date.now() < end; await sleep(50))
      for (const m of this.members) if (!m.ended) {
        const h = await this.reach(m).catch(() => null);
        if (h?.isWritablePrimary) return m;
      }
    throw new Error(`${this.kind} has no primary`);
  }
  connect(options = {}) { return new MongoClient(this.url, { serverSelectionTimeoutMS: 30000, ...options }).connect(); }
  async finish(keep = false) {
    for (const m of this.members) if (!m.ended) await m.kill();
    if (keep) console.log(`files kept in ${this.home}`); else rmSync(this.home, { recursive: true, force: true });
  }
}
