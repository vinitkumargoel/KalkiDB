// Starts, kills and joins servers of either kind. Both run in the image mongo:9.0.9, so that they have the same system around them.
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import { MongoClient } from "mongodb";
export const sleep = (ms, v) => new Promise(r => setTimeout(r, ms, v));
const BIN = process.env.KALKIDB || new URL("../../../target/release/kalkidb", import.meta.url).pathname;
const docker = (...a) => execFileSync("docker", a, { stdio: ["ignore", "pipe", "pipe"] }).toString().trim();
export class Set3 {
  constructor(kind, port, members = 3) {
    this.kind = kind; this.members = members; this.ports = Array.from({ length: members }, (_, i) => port + i);
    this.name = i => `collab-${kind}-${this.ports[i]}`;
    this.uri = `mongodb://${this.ports.map(p => "127.0.0.1:" + p).join(",")}/?replicaSet=rs`;
  }
  async start() {
    this.stop(); // all at once: an old member would take a new one into its set
    for (let i = 0; i < this.members; i++) {
      const common = ["--dbpath", "/data/db", "--port", String(this.ports[i]), "--bind_ip", "127.0.0.1", "--replSet", "rs"];
      if (this.kind == "kalkidb") docker("run", "-d", "--network", "host", "--name", this.name(i), "-v", `${fs.realpathSync(BIN)}:/kalkidb:ro`, "--entrypoint", "/kalkidb", "mongo:9.0.9", ...common, "--dashboard", "off");
      else docker("run", "-d", "--network", "host", "--name", this.name(i), "--entrypoint", "mongod", "--user", "0", "mongo:9.0.9", ...common, "--wiredTigerCacheSizeGB", "1");
    }
    for (let i = 1; i < this.members; i++) await (await this.direct(i)).close();
    const c = await this.direct(0);
    await c.db("admin").command({ replSetInitiate: { _id: "rs", members: this.ports.map((p, i) => ({ _id: i, host: "127.0.0.1:" + p })), settings: { electionTimeoutMillis: 3000 } } });
    await c.close();
    const m = await MongoClient.connect(this.uri, { serverSelectionTimeoutMS: 60000 });
    await m.db("x").collection("x").insertOne({}, { writeConcern: { w: "majority" } }); await m.db("x").dropDatabase(); await m.close();
    return this;
  }
  async direct(i) {
    for (let n = 0; ; n++) try { return await MongoClient.connect(`mongodb://127.0.0.1:${this.ports[i]}/?directConnection=true`, { serverSelectionTimeoutMS: 1000 }); }
    catch (e) { if (n > 60) throw e; await sleep(300); }
  }
  async primary() {
    for (let n = 0; n < 200; n++) {
      for (let i = 0; i < this.members; i++) {
        try { const c = await MongoClient.connect(`mongodb://127.0.0.1:${this.ports[i]}/?directConnection=true`, { serverSelectionTimeoutMS: 500 }); const h = await c.db("admin").command({ hello: 1 }); await c.close(); if (h.isWritablePrimary) return i; } catch {}
      }
      await sleep(200);
    }
    throw new Error("no primary");
  }
  kill(i) { docker("kill", "-s", "KILL", this.name(i)); }
  up(i) { docker("start", this.name(i)); }
  freeze(i) { docker("pause", this.name(i)); }
  thaw(i) { docker("unpause", this.name(i)); }
  logs(i) { return docker("logs", "--tail", "40", this.name(i)); }
  stop() { for (let i = 0; i < this.members; i++) try { docker("rm", "-f", "-v", this.name(i)); } catch {} }
}
