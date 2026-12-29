// KalkiDB over HTTP: the classes, methods and results of MongoDB's driver, for places that have fetch and can't keep a connection.
import * as BSON from "bson";
import make from "./driver.js";

// (change streams, which would need it, don't go over HTTP yet)
class EventEmitter {}
// a document of 16 MB still fits into what the server takes, 24 MB, but no two of them
const { BaseClient, ChangeStream, ...driver } = make({ BSON, EventEmitter, randomUUID: () => crypto.randomUUID(), most: 100_000, much: 20_000_000 });
const { MongoError, MongoAPIError } = driver;
const KIND = "application/bson";
const TIMEOUT = 125_000; // Cloudflare waits no longer
// answers of whatever stands before the database when it didn't get one from there
const NO_ANSWER = [502, 503, 520, 521, 522, 523, 530];
// commands that change nothing, or nothing more when they are sent again
const HARMLESS = ["find", "count", "distinct", "listCollections", "listIndexes", "explain", "ping", "killCursors", "endSessions", "commitTransaction", "abortTransaction"];

/** No answer came. If this was a write, it may have been done all the same: `uncertain` says so. */
class NetworkError extends MongoError {
  get name() { return "NetworkError"; }
}

const wait = (ms) => new Promise((yes) => setTimeout(yes, ms));
const utf8 = new TextEncoder();
/** The command with one more field, a list of documents that are BSON already. */
const withList = (command, name, docs) => {
  const key = utf8.encode(name);
  const places = docs.map((_, i) => utf8.encode(String(i)));
  const list = docs.reduce((n, d, i) => n + d.length + places[i].length + 2, 5);
  const o = new Uint8Array(command.length + key.length + 2 + list);
  const view = new DataView(o.buffer);
  let at = command.length - 1; // over the 0 at its end
  o.set(command.subarray(0, at));
  view.setInt32(0, o.length, true);
  o[at++] = 4;
  o.set(key, at);
  at += key.length + 1;
  view.setInt32(at, list, true);
  at += 4;
  docs.forEach((d, i) => {
    o[at++] = 3;
    o.set(places[i], at);
    at += places[i].length + 1;
    o.set(d, at);
    at += d.length;
  });
  return o;
};

// What is known of each server, for all clients in this isolate or process. It holds plain values only, which Workers may
// share between requests: whether a write that is sent twice is done once, and sessions that are free to number such writes.
const servers = new Map();
const known = (url, key) => {
  const id = `${url} ${key}`;
  if (!servers.has(id)) {
    if (servers.size >= 100) servers.delete(servers.keys().next().value);
    servers.set(id, { once: undefined, free: [] });
  }
  return servers.get(id);
};
const FORGET = 20 * 60_000; // the server forgets sessions after 30 minutes

class Client extends BaseClient {
  #key;
  #known;
  constructor(url, key, options = {}) {
    super(options);
    let u;
    try {
      u = new URL(url);
    } catch {
      throw new MongoAPIError("the first argument is the address of the database, as https://db.example.com");
    }
    if (!/^https?:$/.test(u.protocol)) throw new MongoAPIError("the address begins with https://. MongoDB's own driver connects to mongodb://");
    if (typeof key !== "string" || !/^[\x21-\x7e]+$/.test(key)) throw new MongoAPIError("the second argument is a key from the dashboard's page \"API keys\"");
    const near = /^(localhost|127\.\d+\.\d+\.\d+|\[::1\])$/.test(u.hostname);
    if (u.protocol === "http:" && !near && !options.fetch && !options.insecure) throw new MongoAPIError("over http:// others could read the key: use https://, or the option insecure");
    this.url = u.origin + u.pathname.replace(/\/+$/, "");
    this.#key = key;
    this.#known = known(this.url, key);
  }
  async #fetch(path, body) {
    const { headers, fetch = globalThis.fetch, timeoutMS = TIMEOUT } = this.options;
    const init = { method: body ? "POST" : "GET", redirect: "manual", signal: AbortSignal.timeout(timeoutMS), headers: { "User-Agent": "kalkidb-http/0.1", ...headers, Accept: KIND, Authorization: `Bearer ${this.#key}` } };
    if (body) Object.assign(init, { body }).headers["Content-Type"] = KIND;
    const r = await fetch(this.url + path, init);
    // (read here, so that a connection that breaks in the middle counts as one)
    return { status: r.status, ours: r.headers.get("Content-Type")?.startsWith(KIND), after: Number(r.headers.get("Retry-After")), ref: r.headers.get("CF-Ray"), bytes: new Uint8Array(await r.arrayBuffer()) };
  }
  /** Does the server do a write once that it gets twice? It is asked only when that matters. */
  async #once() {
    if (this.#known.once === undefined) {
      const r = await this.#fetch("/v1/health").catch(() => undefined);
      if (!r?.ours || r.status !== 200) return false;
      this.#known.once = BSON.deserialize(r.bytes).retryableWrites === true;
    }
    return this.#known.once;
  }
  /** Runs one command. `list`: the name of a list of it, its documents as BSON, and whether it can be sent once more. */
  async run(db, command, options, list, check = true) {
    const name = Object.keys(command)[0];
    const session = options?.session;
    const last = command.pipeline?.at?.(-1);
    const harmless = HARMLESS.includes(name) || (name === "aggregate" && !(last && ("$out" in last || "$merge" in last)));
    // a write has a number by which the server knows it again. One session numbers one write at a time.
    let numbered;
    if (!session?.inTransaction() && this.#known.once !== false && (list?.once || name === "findAndModify")) {
      if (session) command.txnNumber = session.next();
      else {
        const { free } = this.#known;
        do numbered = free.pop(); while (numbered && Date.now() - numbered.used > FORGET);
        numbered ??= { id: { id: new BSON.UUID() }, number: 0n };
        numbered.used = Date.now();
        command.lsid = numbered.id;
        command.txnNumber = ++numbered.number;
      }
    }
    const inside = session?.inTransaction() && !["commitTransaction", "abortTransaction"].includes(name);
    let sent = this.encode(db, command, options);
    if (list) sent = withList(sent, list.name, list.docs);
    try {
      for (let left = this.options.retries ?? 2, tries = 0; ; left--, tries++) {
        let r, error;
        try {
          r = await this.#fetch("/v1/command", sent);
        } catch (e) {
          error = e;
        }
        if (r?.ours && ![429, 503].includes(r.status)) return this.decode(r.bytes, options, check);
        const late = error?.name === "TimeoutError";
        // the database itself says these before it does anything
        const refused = r?.ours;
        const lost = !r ? !late : NO_ANSWER.includes(r.status);
        const may = left > 0 && (refused ? !(r.after > 2) : lost && !inside && (harmless || (command.txnNumber !== undefined && (await this.#once()))));
        if (may) {
          await wait(refused ? (r.after || 1) * 1000 : 50 * 4 ** tries * (0.5 + Math.random() / 2));
          continue;
        }
        if (refused) return this.decode(r.bytes, options, check);
        numbered = undefined; // the server may still be at work in this session
        const uncertain = !harmless && name !== "getMore" && (!r || r.status >= 500);
        const why = late ? "the database took too long to answer" : error ? `the database can't be reached: ${error.message}` : explain(r);
        throw new NetworkError(uncertain ? `${why}. The write may have been done all the same` : why, { uncertain, ...(r ? { status: r.status } : {}), ...(error ? { cause: error } : {}), ...(inside || name === "commitTransaction" ? { errorLabels: [name === "commitTransaction" ? "UnknownTransactionCommitResult" : "TransientTransactionError"] } : {}) });
      }
    } finally {
      if (numbered && this.#known.free.length < 100) this.#known.free.push(numbered);
    }
  }
  /** Change streams need a connection that stays. */
  watch() { throw new MongoAPIError("change streams don't work over HTTP yet"); }
  async close() {}
  async [Symbol.asyncDispose ?? Symbol.for("Symbol.asyncDispose")]() {}
}
/** What an answer means that is not the database's. */
const explain = ({ status, ref }) => {
  const said = `the answer didn't come from KalkiDB (status ${status}${ref ? `, Cloudflare's number for it is ${ref}` : ""})`;
  if (status >= 300 && status < 400) return `${said}: it leads to another page. Does Cloudflare Access need its service token, in the option headers?`;
  if (status === 403) return `${said}: something before the database refused the request, such as Cloudflare Access, Bot Fight Mode or Browser Integrity Check`;
  if (status === 524) return `${said}: the command took longer than Cloudflare waits`;
  if (status === 502 || status === 530) return `${said}: is the server on, and cloudflared connected to the port of --http?`;
  return said;
};
for (const c of [driver.Db, driver.Collection]) c.prototype.watch = Client.prototype.watch;

/** A client for the database at this address, such as "https://db.example.com", with a key from the dashboard. */
export const connect = (url, key, options) => new Client(url, key, options);
export { Client, NetworkError, BSON };
export const { Db, Collection, FindCursor, AggregationCursor, ClientSession, BulkWriteResult, MongoServerError, MongoBulkWriteError } = driver;
export { MongoError, MongoAPIError };
export { Binary, Decimal128, Double, Int32, Long, MaxKey, MinKey, ObjectId, Timestamp, UUID } from "bson";
