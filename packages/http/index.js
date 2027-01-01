// KalkiDB over HTTP: the classes, methods and results of MongoDB's driver, for places that have fetch and can't keep a connection.
import * as BSON from "bson";
import make from "./driver.js";

// (change streams, which would need it, don't go over HTTP yet)
class EventEmitter {}
// a document of 16 MB still fits into what the server takes, 24 MB, but no two of them
const { BaseClient, ChangeStream, ...driver } = make({ BSON, EventEmitter, randomUUID: () => crypto.randomUUID(), most: 100_000, much: 20_000_000 });
const { MongoError, MongoAPIError, MongoServerError } = driver;
const KIND = "application/bson";
const LARGEST = 24 * 1024 * 1024; // of a request, for the server
const MOST = 100; // commands in one
const PATIENCE = 8; // how often it is sent again to a server that has no place for it
const TIMEOUT = 125_000; // Cloudflare waits no longer
// answers of whatever stands before the database when it didn't get one from there
const NO_ANSWER = [502, 503, 520, 521, 522, 523, 530];
// commands that change nothing, or nothing more when they are sent again
const HARMLESS = ["find", "count", "distinct", "listCollections", "listIndexes", "explain", "ping", "killCursors", "endSessions", "commitTransaction", "abortTransaction"];

/** No answer came. If this was a write, it may have been done all the same: `uncertain` says so. */
class NetworkError extends MongoError {
  get name() { return "NetworkError"; }
}

const wait = (ms, signal) => new Promise((yes, no) => {
  const stop = () => { clearTimeout(timer); no(signal.reason); };
  const timer = setTimeout(() => { signal?.removeEventListener("abort", stop); yes(); }, ms);
  signal?.addEventListener("abort", stop, { once: true });
});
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

const isHarmless = (name, command) => {
  const last = command.pipeline?.at?.(-1);
  return HARMLESS.includes(name) || (name === "aggregate" && !(last && ("$out" in last || "$merge" in last)));
};
const repeatable = (name, list) => list?.once || name === "findAndModify";

/** What `batch` gives to its function: a client whose commands wait until they can go together. */
class Batch extends BaseClient {
  #parent;
  #how;
  #waiting = [];
  #going = new Set(); // what an operation wants after its first command
  #failed = false; // so nothing after it runs
  constructor(parent, how) {
    super(parent.options);
    this.#parent = parent;
    this.#how = how;
  }
  run(db, command, options, list, check = true) {
    const waiting = this.#waiting;
    if (options?.session) return Promise.reject(new MongoAPIError("a batch has no sessions: use its option transaction"));
    if (this.#how.transaction && (!waiting || list?.more)) return Promise.reject(new MongoAPIError("this operation needs more than one command, so it can't be in a transaction of one request"));
    // whatever an operation still wants after its first command
    if (!waiting) {
      const p = this.#parent.run(db, command, options, list, check);
      const note = p.then((r) => { if (r.writeErrors?.length) this.#failed = true; }, () => { this.#failed = true; }).finally(() => this.#going.delete(note));
      this.#going.add(note);
      return p;
    }
    return new Promise((yes, no) => waiting.push({ db, command, options, list, check, yes, no }));
  }
  drop() {
    for (const w of this.#waiting) w.no(new MongoAPIError("the batch was not sent"));
    this.#waiting = undefined;
  }
  async send(...way) {
    const all = this.#waiting;
    const { ordered = true } = this.#how;
    this.#waiting = undefined;
    if (!all.length) return;
    let wrong;
    for (let from = 0; from < all.length; ) {
      if (this.#failed && ordered) {
        for (const w of all.slice(from)) w.no(new MongoAPIError("this command didn't run, because one before it failed"));
        break;
      }
      // an operation that takes more than one command does all of them before the next one begins
      const long = all.findIndex((w, i) => i >= from && w.list?.more);
      const end = long < 0 ? all.length : long + 1;
      try {
        if (all.length > MOST) throw new MongoAPIError(`a batch can have ${MOST} commands, and this one has ${all.length}`);
        await this.#sendSome(all.slice(from, end), ...way);
      } catch (e) {
        if (!(e instanceof MongoServerError)) {
          for (const w of all) w.no(e);
          return;
        }
        wrong ??= e;
      }
      from = end;
      if (from < all.length) for (await wait(0); this.#going.size; await wait(0)) await Promise.all(this.#going);
    }
    if (wrong) throw wrong; // all is done, but not confirmed as asked
  }
  async #sendSome(all, send, number, giveBack) {
    const { transaction = false, ordered = true, signal } = this.#how;
    const own = [];
    let lost = false;
    try {
      const commands = all.map(({ db, command, options, list }) => {
        if (transaction) delete command.writeConcern; // it has one for all
        else if (repeatable(Object.keys(command)[0], list)) own.push(number(command));
        const c = this.encode(db, command, options);
        return list ? withList(c, list.name, list.docs) : c;
      });
      const harmless = all.every(({ command }) => isHarmless(Object.keys(command)[0], command));
      const numbered = !transaction && all.every(({ command }) => command.txnNumber !== undefined || isHarmless(Object.keys(command)[0], command));
      const signals = [signal, ...all.map((w) => w.options?.signal)].filter(Boolean);
      const head = BSON.serialize({ transaction, ordered, ...(transaction && this.writeConcern ? { writeConcern: this.writeConcern } : {}) });
      const r = BSON.deserialize(await send("/v1/batch", withList(head, "commands", commands), harmless, numbered, signals.length ? AbortSignal.any(signals) : undefined), { raw: true, fieldsAsRaw: { results: true } });
      if (Number(r.ok) !== 1) {
        const { failed, ...e } = r;
        const error = this.failed(BSON.deserialize(BSON.serialize(e)));
        // what others hear is that nothing was done: the one that failed says why
        all[failed]?.no(error);
        for (const w of all) w.no(error);
        return;
      }
      all.forEach((w, i) => {
        try {
          if (i < r.results.length) {
            const d = this.decode(r.results[i], w.options, w.check);
            if (d.writeErrors?.length) this.#failed = true;
            w.yes(d);
          } else w.no(new MongoAPIError("this command didn't run, because one before it failed"));
        } catch (e) {
          this.#failed = true;
          w.no(e);
        }
      });
      const w = r.writeConcernError;
      if (w) throw new MongoServerError(BSON.deserialize(w));
    } catch (e) {
      lost = !(e instanceof MongoServerError);
      throw e;
    } finally {
      if (!lost) for (const s of own) if (s) giveBack(s);
    }
  }
}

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
  async #fetch(path, body, signal) {
    const { headers, fetch = globalThis.fetch, timeoutMS = TIMEOUT } = this.options;
    const init = { method: body ? "POST" : "GET", redirect: "manual", signal: signal ? AbortSignal.any([signal, AbortSignal.timeout(timeoutMS)]) : AbortSignal.timeout(timeoutMS), headers: { "User-Agent": "kalkidb-http/0.1", ...headers, Accept: KIND, Authorization: `Bearer ${this.#key}` } };
    if (body) Object.assign(init, { body }).headers["Content-Type"] = KIND;
    const r = await fetch(this.url + path, init);
    // (read here, so that a connection that breaks in the middle counts as one)
    return { status: r.status, ours: r.headers.get("Content-Type")?.startsWith(KIND), full: r.headers.get("X-KalkiDB") === "busy", after: Number(r.headers.get("Retry-After")), ref: r.headers.get("CF-Ray"), bytes: new Uint8Array(await r.arrayBuffer()) };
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
  /** Gives a write a number by which the server knows it again, and a session, which numbers one write at a time: to be given back. */
  #number(command) {
    const { free } = this.#known;
    let s;
    do s = free.pop(); while (s && Date.now() - s.used > FORGET);
    s ??= { id: { id: new BSON.UUID() }, number: 0n };
    s.used = Date.now();
    command.lsid = s.id;
    command.txnNumber = ++s.number;
    return s;
  }
  #giveBack(s) { if (this.#known.free.length < 100) this.#known.free.push(s); }
  /** Sends a request until it is answered. `harmless`: it can be sent again; `numbered`: it can be if the server knows it again. */
  async #send(path, sent, harmless, numbered, signal) {
    if (sent.length > LARGEST) throw new MongoAPIError(`a request can have 24 MB, and this one has ${Math.ceil(sent.length / 2 ** 20)}: send it in parts`);
    const { retries = 2 } = this.options;
    // (requests don't wait for each other here: a Worker may not let one go on with another's)
    for (let tries = 0, full = 0; ;) {
      let r, error;
      signal?.throwIfAborted();
      try {
        r = await this.#fetch(path, sent, signal);
      } catch (e) {
        signal?.throwIfAborted(); // the user's own reason
        error = e;
      }
      const busy = r?.full || (r?.ours && [429, 503].includes(r.status));
      if (r?.ours && !busy) return r.bytes;
      const late = error?.name === "TimeoutError";
      const lost = r ? NO_ANSWER.includes(r.status) : !late;
      // (when it is busy, the database says so before it does anything)
      if (busy && retries > 0 && full < PATIENCE && !(r.after > 2)) {
        // at random, or all would come back together
        await wait(Math.min(4000, 500 * 2 ** full++) * (0.25 + Math.random()), signal);
        continue;
      }
      if (!busy && lost && tries < retries && (harmless || (numbered && (await this.#once())))) {
        await wait(50 * 4 ** tries++ * (0.5 + Math.random() / 2), signal);
        continue;
      }
      if (r?.full) throw new MongoServerError({ ok: 0, code: 91, errmsg: "The server has too many requests at a time. Nothing was done." });
      if (busy) return r.bytes;
      const uncertain = !harmless && (!r || r.status >= 500);
      const why = late ? "the database took too long to answer" : error ? `the database can't be reached: ${error.message}` : explain(r);
      throw new NetworkError(uncertain ? `${why}. The write may have been done all the same` : why, { uncertain, ...(r ? { status: r.status } : {}), ...(error ? { cause: error } : {}) });
    }
  }
  /** Runs one command. `list`: the name of a list of it, its documents as BSON, and whether it can be sent `once` more. */
  async run(db, command, options, list, check = true) {
    const name = Object.keys(command)[0];
    const session = options?.session;
    const inside = session?.inTransaction() && !["commitTransaction", "abortTransaction"].includes(name);
    let own;
    if (!session?.inTransaction() && this.#known.once !== false && repeatable(name, list)) {
      // not in the user's session: requests that are on their way together can pass each other, and it takes numbers in order only
      session?.apply(this, {});
      if (session) options = { ...options, session: undefined };
      own = this.#number(command);
    }
    let sent = this.encode(db, command, options);
    if (list) sent = withList(sent, list.name, list.docs);
    try {
      return this.decode(await this.#send("/v1/command", sent, !inside && isHarmless(name, command), !inside && command.txnNumber !== undefined, options?.signal), options, check);
    } catch (e) {
      if (!(e instanceof MongoServerError)) own = undefined; // the server may still be at work in this session
      if (e instanceof NetworkError) {
        if (name === "getMore" || (inside && isHarmless(name, command))) Object.assign(e, { uncertain: false });
        if (name === "commitTransaction") {
          e.uncertain = true;
          e.message += ". The transaction may have been done all the same";
          e.errorLabels.push("UnknownTransactionCommitResult");
        }
        else if (inside) e.errorLabels.push("TransientTransactionError");
      }
      throw e;
    } finally {
      if (own) this.#giveBack(own);
    }
  }
  /** Sends the commands of several operations in one request, with the options `transaction`, `ordered` and `signal`. `f` gets a client, and gives back a list of what it started with that. */
  async batch(f, options = {}) {
    const b = new Batch(this, options);
    const strange = Object.keys(options).find((k) => !["transaction", "ordered", "signal"].includes(k));
    if (strange) throw new MongoAPIError(`batch has no option ${strange}`);
    if (options.transaction && options.ordered === false) throw new MongoAPIError("a transaction is always ordered");
    const all = f(b);
    if (!Array.isArray(all)) {
      Promise.resolve(all).catch(() => {});
      b.drop();
      throw new MongoAPIError("the function gives back a list of the operations, without waiting for them");
    }
    const done = Promise.all(all);
    let wrong;
    done.catch((e) => (wrong ??= e));
    await wait(0); // now each operation has said what it wants
    if (wrong) {
      b.drop(); // one can't be done at all, so none is
      throw wrong;
    }
    await b.send((path, sent, ...how) => this.#send(path, sent, ...how), (c) => this.#known.once !== false && this.#number(c), (s) => this.#giveBack(s));
    // the first in their order: those that didn't run hear of it before the one that failed
    const failed = (await Promise.allSettled(all)).find((r) => r.status === "rejected");
    if (failed) throw failed.reason;
    return done;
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
// also with a key for single collections, which may not list the others
driver.Db.prototype.collections = async function (options) {
  return (await this.listCollections({}, { ...options, nameOnly: true, authorizedCollections: true }).toArray()).map((c) => this.collection(c.name));
};
for (const c of [driver.Db, driver.Collection]) c.prototype.watch = Client.prototype.watch;

/** A client for the database at this address, such as "https://db.example.com", with a key from the dashboard. */
export const connect = (url, key, options) => new Client(url, key, options);
export { Client, NetworkError, BSON };
export const { Db, Collection, FindCursor, AggregationCursor, ClientSession, BulkWriteResult, MongoBulkWriteError } = driver;
export { MongoError, MongoAPIError, MongoServerError };
export { Binary, Decimal128, Double, Int32, Long, MaxKey, MinKey, ObjectId, Timestamp, UUID } from "bson";
