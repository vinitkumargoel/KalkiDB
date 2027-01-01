// The fast way from Node.js to a KalkiDB server: the classes, methods and results of MongoDB's driver, over a few connections that carry
// many commands at a time. address.js reads the address, line.js is one connection, and server.js decides which one a command takes.
"use strict";
const { EventEmitter } = require("node:events");
const { randomUUID } = require("node:crypto");
const { setTimeout, clearTimeout, setInterval, clearInterval } = require("node:timers");
const BSON = require("bson");
const address = require("./address.js");
const { Broken, open, now } = require("./line.js");
const { Server } = require("./server.js");

const driver = require("./driver.js")({ BSON, EventEmitter, randomUUID, most: 100_000, much: 47_000_000 });
const { BaseClient, MongoError, MongoAPIError, MongoServerError } = driver;

const LARGE = 64 * 1024; // bytes of a command that gets a connection of its own
const MANY = 10; // the same for documents or statements
const FORGET = 20 * 60_000; // the server forgets sessions after 30 minutes
// commands that change nothing, or nothing more when they are sent again
const HARMLESS = new Set(["find", "count", "distinct", "listCollections", "listIndexes", "listDatabases", "explain", "ping", "hello", "buildInfo", "serverStatus", "dbStats", "collStats", "killCursors", "endSessions", "commitTransaction", "abortTransaction"]);
const ENDS = new Set(["commitTransaction", "abortTransaction"]);
const WRITES = new Set(["insert", "update", "delete", "findAndModify"]);
// what a server says that isn't the primary, or not for long: nothing was done
const AWAY = new Set([10107, 13435, 13436, 11600, 11602, 189, 91, 10058]);

/** No answer came. If this was a write, it may have been done all the same: `uncertain` says so. */
class MongoNetworkError extends MongoError {
  get name() { return "MongoNetworkError"; }
}
/** No server could be reached that takes commands. */
class MongoServerSelectionError extends MongoNetworkError {
  get name() { return "MongoServerSelectionError"; }
}
class MongoWaitQueueTimeoutError extends MongoError {
  get name() { return "MongoWaitQueueTimeoutError"; }
}

// (one with a toBSON, such as a document of Mongoose, may hold itself, and only what that gives back is sent)
const isPlain = (v) => v !== null && typeof v === "object" && v._bsontype === undefined && typeof v.toBSON !== "function" && !(v instanceof Date) && !(v instanceof Uint8Array) && !(v instanceof RegExp);
/** The fields that a filter names, and with what operators: two with the same take about as long. */
const shape = (filter) => {
  let s = "";
  if (filter instanceof Map) filter = Object.fromEntries(filter);
  if (typeof filter?.toBSON === "function") return " ?";
  for (const k in filter) {
    s += ` ${k}`;
    const v = filter[k];
    if (Array.isArray(v)) {
      // $or and $and have a few filters, $in may have thousands of values
      if (v.length > 100) s += "+";
      for (let i = 0; i < v.length && i < 10; i++) if (isPlain(v[i])) s += `(${shape(v[i])})`;
    } else if (v instanceof RegExp) s += "~";
    else if (isPlain(v)) s += `{${shape(v)}}`;
  }
  return s;
};
/** Waits for something, but no longer than until the user has had enough. */
const unless = (signal, p) => {
  if (!signal) return p;
  return new Promise((yes, no) => {
    const stop = () => no(signal.reason);
    if (signal.aborted) stop();
    else signal.addEventListener("abort", stop, { once: true });
    p.then(yes, no).finally(() => signal.removeEventListener("abort", stop));
  });
};
/** The members that a server names, without what can't be read as a place. */
const places = (list) => list.flatMap((h) => {
  try {
    return h ? [address.place(h)] : [];
  } catch {
    return [];
  }
});
const words = (o) => (o === undefined ? "" : JSON.stringify(o instanceof Map ? [...o] : o));
/** What a command is like, for server.js. Undefined: it needs a connection of its own. */
const kindOf = (name, db, command, list) => {
  const of = `${name} ${db}.${command[name]}`;
  switch (name) {
    case "find":
      return command.tailable ? undefined : `${of}${shape(command.filter)} ${words(command.sort)} ${words(command.hint)} ${command.limit > 0 && command.limit <= 100} ${command.skip > 100}`;
    case "count":
    case "distinct":
      return `${of} ${command.key}${shape(command.query)} ${words(command.hint)}`;
    case "findAndModify":
      return `${of}${shape(command.query)} ${words(command.sort)}`;
    case "insert":
    case "update":
    case "delete":
      return list && list.docs.length <= MANY ? `${of}${shape(list.filter)}` : undefined;
    case "ping":
      return name;
    case "aggregate": {
      if (!Array.isArray(command.pipeline)) return undefined; // the server says what is wrong
      let s = of;
      for (const stage of command.pipeline) {
        for (const k in stage) {
          if (k === "$changeStream" || k === "$out" || k === "$merge") return undefined;
          s += ` ${k}${k === "$match" ? shape(stage[k]) : ""}`;
        }
      }
      return s;
    }
  }
  return undefined;
};
const isHarmless = (name, command) => {
  const last = name === "aggregate" ? command.pipeline?.at?.(-1) : undefined;
  return HARMLESS.has(name) || (name === "aggregate" && !(last && ("$out" in last || "$merge" in last)));
};

/** A database server, or a replica set. Make one with `MongoClient.connect` or `new MongoClient(...)`, which connects at its first use. */
class MongoClient extends BaseClient {
  #settings;
  #server;
  #finding;
  #hosts;
  #beat;
  #checking = false;
  #closed = false;
  #free = []; // sessions that number writes, one at a time each
  constructor(url, options = {}) {
    let settings;
    try {
      settings = address.read(url, options);
    } catch (e) {
      throw new MongoAPIError(e.message, { cause: e });
    }
    super(options);
    this.writeConcern ??= settings.writeConcern;
    this.#settings = { ...settings, salted: new Map() };
    this.#hosts = settings.hosts;
  }
  static connect(url, options) { return new MongoClient(url, options).connect(); }
  /** Finds the server and signs in. Commands do that by themselves; this says at once when it does not work. */
  async connect() {
    this.#closed = false;
    if (!this.#server) await this.#find();
    return this;
  }
  /** The database with this name, or the one that the address names. */
  db(name = this.#settings.db ?? "test", options) { return super.db(name, options); }

  /** Is there a server that takes commands right now? */
  get connected() { return this.#server !== undefined; }

  // ---- which server ----

  #find() { return (this.#finding ??= this.#search().finally(() => (this.#finding = undefined))); }
  async #search() {
    const { serverSelectionTimeoutMS: most } = this.#settings;
    const end = now() + most;
    const said = new Map();
    for (let pause = 20; ; pause = Math.min(500, pause * 2)) {
      const line = await this.#ask(said, end);
      if (this.#closed) {
        line?.close();
        throw new MongoAPIError("the client is closed");
      }
      if (line) return this.#take(line);
      if (now() + pause >= end) break;
      await new Promise((yes) => setTimeout(yes, pause));
    }
    const why = [...said].map(([place, e]) => `${place}: ${e.message}`).join("; ");
    throw new MongoServerSelectionError(`no server takes commands. ${why}`, { uncertain: false, cause: [...said.values()].at(-1) });
  }
  /** Asks all servers that are known, and those that they know, who takes writes. Resolves to a connection to the first that does. */
  #ask(said, end) {
    const { replicaSet, directConnection, connectTimeoutMS } = this.#settings;
    return new Promise((yes, no) => {
      const asked = new Set();
      let open_ = 0, done = false;
      const ask = (place) => {
        if (asked.has(place) || done) return;
        asked.add(place);
        open_++;
        const left = Math.max(1, end - now());
        open(place, this.#settings, connectTimeoutMS ? Math.min(connectTimeoutMS, left) : left).then((line) => {
          const h = line.hello;
          if (done) return line.close();
          if (replicaSet !== undefined && h.setName !== replicaSet) said.set(place, new Error(h.setName === undefined ? "it is not in a replica set" : `its replica set is ${h.setName}, not ${replicaSet}`));
          else if (!line.proven || (h.arbiterOnly && !directConnection)) said.set(place, new Error("it is an arbiter"));
          else if (directConnection || h.isWritablePrimary) {
            done = true;
            if (h.hosts && !directConnection) this.#hosts = [...new Set([...places(h.hosts), ...this.#settings.hosts])];
            return yes(line);
          } else {
            said.set(place, new Error("it is not the primary"));
            places([h.primary, ...(h.hosts ?? [])]).forEach(ask);
          }
          line.close();
        }).catch((e) => {
          said.set(place, e);
          // a wrong password stays wrong
          if (e.reply && !AWAY.has(e.reply.code) && !done) {
            done = true;
            no(new MongoServerError(e.reply));
          }
        }).finally(() => { if (!--open_ && !done) yes(); });
      };
      this.#hosts.forEach(ask);
    });
  }
  #take(line) {
    const server = new Server(line, this.#settings, () => { if (this.#server === server) this.#server = undefined; });
    this.#server = server;
    this.#beat ??= setInterval(() => this.#look(), this.#settings.heartbeatFrequencyMS).unref();
    if (line.closed) server.leave();
    return server;
  }
  /** Someone who waits for an answer can't tell a slow server from one that is gone. So from time to time a new connection asks. */
  async #look() {
    const server = this.#server;
    const { socketTimeoutMS, heartbeatFrequencyMS: every, connectTimeoutMS } = this.#settings;
    if (!server || this.#checking) return;
    if (socketTimeoutMS) server.endLate(socketTimeoutMS);
    server.beat();
    if (!server.waits(every)) return;
    this.#checking = true;
    const began = now();
    try {
      const line = await open(server.place, this.#settings, connectTimeoutMS || every);
      const primary = line.hello.isWritablePrimary;
      line.close();
      if (!primary && !this.#settings.directConnection) server.leave();
    } catch (e) {
      // one that had no room for another connection is still at work for those that are there, and so is one that has said something meanwhile
      if (!e.reply && !e.met && !server.heard(began)) server.end(e);
    } finally {
      this.#checking = false;
    }
  }

  // ---- commands ----

  /** The name of a new session: in the types of the `bson` that `encode` uses. */
  sessionId() { return { id: new BSON.UUID() }; }
  /** Gives a write a number by which the server knows it again, and a session, which numbers one write at a time: to be given back. */
  #number(command) {
    let s;
    do s = this.#free.pop(); while (s && Date.now() - s.used > FORGET);
    s ??= { id: this.sessionId(), number: 0n };
    s.used = Date.now();
    command.lsid = s.id;
    command.txnNumber = ++s.number;
    return s;
  }
  /** Runs one command. `list`: the name of a list of it, its documents as BSON, whether it can be sent `once` more, and the `filter` of a single one. */
  async run(db, command, options, list, check = true) {
    if (this.#closed) throw new MongoAPIError("the client is closed");
    let name;
    for (name in command) break;
    const { session, signal } = options ?? {};
    signal?.throwIfAborted();
    const open_ = session?.inTransaction() === true;
    const ends = ENDS.has(name);
    const inside = open_ && !ends;
    const { retryReads, retryWrites } = this.#settings;
    let server = this.#server ?? (await unless(signal, this.#find()));
    let own;
    if (retryWrites && server.numbers && !open_ && (list?.once || name === "findAndModify")) {
      // not in the user's session: commands that are on their way together can pass each other, and it takes numbers in order only
      if (session) {
        session.apply(this, {});
        options = { ...options, session: undefined };
      }
      own = this.#number(command);
    }
    const urgent = ends || (inside && !session.starts);
    const sent = this.encode(db, command, options);
    const harmless = isHarmless(name, command);
    const again = !inside && (own !== undefined || (retryReads && harmless));
    // what the user hears when no answer comes
    const fate = { inside, commits: name === "commitTransaction", doubt: name === "commitTransaction" || !(inside || harmless || name === "getMore"), sent: false };
    let kind;
    if (!open_ && !ends && sent.length < LARGE && !this.#waits(server, name, command.writeConcern)) {
      kind = kindOf(name, db, command, list);
      if (kind !== undefined && list && list.docs.reduce((n, d) => n + d.length, 0) > LARGE) kind = undefined;
    }
    const end = now() + this.#settings.serverSelectionTimeoutMS;
    try {
      for (let tries = 0; ; ) {
        let reply;
        try {
          reply = await server.ask(sent, list, kind, urgent, signal);
        } catch (e) {
          if (e?.full) throw new MongoWaitQueueTimeoutError(e.message);
          if (!(e instanceof Broken)) throw e; // the user's own reason
          fate.sent ||= e.sent;
          if (this.#closed) throw this.#lost("the client was closed", e, fate);
          // what never left can go to the next one, whatever it is
          if (e.sent ? !again || tries++ : now() >= end) throw this.#lost(`the connection to the database was lost: ${e.message}`, e, fate);
          server = await this.#next(e, fate, tries > 0, signal);
          continue;
        }
        try {
          const r = this.decode(reply, options, check);
          // done, but not confirmed by the others: the primary was about to step down. The next one says whether it was kept
          const doubt = own && r.writeConcernError;
          if (doubt && (AWAY.has(Number(doubt.code)) || r.errorLabels?.includes("RetryableWriteError")) && !tries++) {
            if (AWAY.has(Number(doubt.code))) server.leave();
            server = await this.#next(new MongoServerError({ ...doubt, errorLabels: r.errorLabels }), fate, false, signal);
            continue;
          }
          return r;
        } catch (e) {
          if (!(e instanceof MongoServerError)) throw e;
          const away = AWAY.has(e.code);
          if (away) {
            server.leave();
            e.resumable = true;
          }
          if ((away || e.hasErrorLabel("RetryableWriteError")) && again && !tries++) {
            server = await this.#next(e, fate, false, signal);
            continue;
          }
          throw e;
        }
      }
    } catch (e) {
      if (!(e instanceof MongoServerError)) own = undefined; // the server may still be at work in this session
      throw e;
    } finally {
      if (own && this.#free.length < 1000) this.#free.push(own);
    }
  }
  /** The server for another try. If there is none, the error is that of the first one, when the command may have been done. */
  async #next(e, fate, sent, signal) {
    try {
      return this.#server ?? (await unless(signal, this.#find()));
    } catch (none) {
      if (signal?.aborted) throw signal.reason;
      if (e instanceof MongoServerError) throw e;
      throw sent ? this.#lost(`the connection to the database was lost: ${e.message}, and ${none.message}`, e, fate) : none;
    }
  }
  /** Does the answer to this wait for other members or for the disk? The commands behind it would wait too. */
  #waits(server, name, concern) {
    if (!WRITES.has(name)) return false;
    if (concern?.j || (concern?.w !== undefined && concern.w !== 1 && concern.w !== 0)) return true;
    return server.isSet && concern?.w === undefined;
  }
  #lost(message, cause, { inside, commits, doubt, sent }) {
    const uncertain = sent && doubt; // whichever try it was that left
    const e = new MongoNetworkError(uncertain ? `${message}. It may have been done all the same` : message, { uncertain, resumable: true, cause });
    if (commits) e.errorLabels.push("UnknownTransactionCommitResult");
    else if (inside) e.errorLabels.push("TransientTransactionError");
    return e;
  }
  /** Closes all connections. Commands that are still on their way fail. */
  async close() {
    if (this.#closed) return;
    this.#closed = true;
    clearInterval(this.#beat);
    this.#beat = undefined;
    const server = this.#server;
    this.#server = undefined;
    if (server) {
      const ids = this.#free.splice(0).map((s) => s.id);
      if (ids.length) {
        let timer;
        const bye = server.ask(this.encode("admin", { endSessions: ids }), undefined, undefined, true).catch(() => {});
        await Promise.race([bye, new Promise((yes) => (timer = setTimeout(yes, 1000)))]);
        clearTimeout(timer);
      }
      server.end(new Error("the client was closed"));
      this.emit("close");
    }
  }
  async [Symbol.asyncDispose ?? Symbol.for("Symbol.asyncDispose")]() { await this.close(); }
}

// (one line for each: only so does Node.js find the names for `import { ObjectId } from "@kalkidb/client"`)
exports.MongoClient = MongoClient;
exports.MongoNetworkError = MongoNetworkError;
exports.MongoServerSelectionError = MongoServerSelectionError;
exports.MongoWaitQueueTimeoutError = MongoWaitQueueTimeoutError;
exports.Db = driver.Db;
exports.Collection = driver.Collection;
exports.FindCursor = driver.FindCursor;
exports.AggregationCursor = driver.AggregationCursor;
exports.ClientSession = driver.ClientSession;
exports.ChangeStream = driver.ChangeStream;
exports.BulkWriteResult = driver.BulkWriteResult;
exports.MongoError = driver.MongoError;
exports.MongoAPIError = driver.MongoAPIError;
exports.MongoServerError = driver.MongoServerError;
exports.MongoBulkWriteError = driver.MongoBulkWriteError;
exports.BSON = BSON;
exports.Binary = BSON.Binary;
exports.Decimal128 = BSON.Decimal128;
exports.Double = BSON.Double;
exports.Int32 = BSON.Int32;
exports.Long = BSON.Long;
exports.MaxKey = BSON.MaxKey;
exports.MinKey = BSON.MinKey;
exports.ObjectId = BSON.ObjectId;
exports.Timestamp = BSON.Timestamp;
exports.UUID = BSON.UUID;
