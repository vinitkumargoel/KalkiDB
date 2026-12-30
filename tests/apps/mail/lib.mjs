// Shared by all parts: the two servers, seeded random numbers, made-up words, and the comparison of two answers.
import { spawn, execFileSync } from "node:child_process";
import { mkdirSync, openSync, rmSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { MongoClient, BSON } from "mongodb";
export const { EJSON, ObjectId, Long, Double, Decimal128, Binary, Int32, Timestamp } = BSON;

export const REPO = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../../..");
export const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
export const PORTS = { mongodb: +(process.env.MONGODB_PORT || 27401), kalkidb: +(process.env.KALKIDB_PORT || 27402) };
const HOME = process.env.MAIL_HOME || "/tmp/mail-servers";

export function launch(kind, { port = PORTS[kind], dir = `${HOME}/${kind}-${port}`, fresh = false, extra = [] } = {}) {
  if (fresh) rmSync(dir, { recursive: true, force: true });
  mkdirSync(dir, { recursive: true });
  const [cmd, ...rest] = kind === "kalkidb" ? [process.env.KALKIDB ?? `${REPO}/target/release/kalkidb`, "--dashboard", "off"]
    : [...execFileSync("python3", [`${REPO}/tests/harness/mongodb.py`, "mongod"]).toString().trim().split(" "), "--wiredTigerCacheSizeGB", "2"];
  const log = openSync(`${dir}.log`, "a");
  const p = spawn(cmd, [...rest, "--replSet", "rs", "--port", String(port), "--dbpath", dir, "--bind_ip", "127.0.0.1", "--setParameter", "enableTestCommands=1", "--setParameter", "ttlMonitorSleepSecs=1", ...extra], { stdio: ["ignore", log, log] });
  p.gone = new Promise((r) => p.once("exit", (code, signal) => r({ code, signal })));
  p.port = port; p.dir = dir;
  return p;
}
export async function ready(port) {
  for (let n = 0; ; n++) try {
    const c = await MongoClient.connect(uri(port), { serverSelectionTimeoutMS: 1000 }), a = c.db("admin");
    let h = await a.command({ hello: 1 });
    if (!h.setName) await a.command({ replSetInitiate: { _id: "rs", members: [{ _id: 0, host: `127.0.0.1:${port}` }] } });
    while (!(h = await a.command({ hello: 1 })).isWritablePrimary) await sleep(50);
    await c.close(); return;
  } catch (e) { if (n > 200) throw e; await sleep(50); }
}
export const uri = (port) => `mongodb://127.0.0.1:${port}/?directConnection=true`;
export async function connect(dbName, options = {}) {
  const out = {};
  for (const name of ["mongodb", "kalkidb"]) {
    const client = await MongoClient.connect(uri(PORTS[name]), { maxPoolSize: 60, ...options });
    out[name] = { name, client, db: client.db(dbName) };
  }
  return out;
}
export function rng(seed) {
  let a = seed >>> 0;
  const f = () => { a = (a + 0x6d2b79f5) | 0; let t = Math.imul(a ^ (a >>> 15), 1 | a); t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t; return ((t ^ (t >>> 14)) >>> 0) / 4294967296; };
  f.int = (n) => Math.floor(f() * n); f.pick = (l) => l[f.int(l.length)]; f.maybe = (p) => f() < p;
  f.some = (l, n) => { const c = [...l], o = []; while (o.length < n && c.length) o.push(c.splice(f.int(c.length), 1)[0]); return o; };
  f.zipf = (n) => Math.min(n - 1, Math.max(0, Math.floor(n ** f()) - 1));
  return f;
}
export const oid = (kind, n) => new ObjectId(kind.toString(16).padStart(8, "0") + n.toString(16).padStart(16, "0"));

export const canon = (v) => EJSON.stringify(v, { relaxed: false });
const sortDeep = (v) => Array.isArray(v) ? v.map(sortDeep) : v && typeof v === "object" ? Object.fromEntries(Object.entries(v).sort(([a], [b]) => (a < b ? -1 : 1)).map(([k, x]) => [k, sortDeep(x)])) : v;
const loose = (v) => Array.isArray(v) ? v.map(canon).sort().join("\n") : canon(v);
const fieldless = (v) => canon(sortDeep(JSON.parse(canon(v))));
export async function attempt(f) {
  const t = performance.now();
  try { const v = await f(); return { v, ms: performance.now() - t }; }
  catch (e) { return { v: { error: e.code ?? e.name, message: String(e.message).slice(0, 400), ...(e.writeErrors ? { at: [e.writeErrors].flat().map((w) => [w.index, w.code]) } : {}) }, failed: true, ms: performance.now() - t }; }
}
// "same", or how two answers differ
export function differ(a, b) {
  if (a.failed || b.failed) {
    if (a.failed && b.failed) return canon([a.v.error, a.v.at]) === canon([b.v.error, b.v.at]) ? (a.v.message === b.v.message ? "same" : "error text") : "error code";
    return a.failed ? "only mongodb fails" : "only kalkidb fails";
  }
  if (canon(a.v) === canon(b.v)) return "same";
  if (loose(a.v) === loose(b.v)) return "order of documents";
  return fieldless(a.v) === fieldless(b.v) ? "order of fields" : "values";
}
