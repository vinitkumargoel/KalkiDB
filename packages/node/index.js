// KalkiDB inside a program: the classes, methods and results of MongoDB's driver, on a local directory.
"use strict";
const { EventEmitter } = require("node:events");
const { randomUUID } = require("node:crypto");
const { performance } = require("node:perf_hooks");
const { setImmediate } = require("node:timers"); // the real one, also where tests put others in its place later
const BSON = require("bson");
const addon = require("./kalkidb.node");

const driver = require("./driver.js")({ BSON, EventEmitter, randomUUID, most: 100_000, much: 47_000_000 });
const { BaseClient, MongoError, MongoAPIError } = driver;
const TRANSACTIONS = 1;

// Quick commands are answered at once, and awaiting such answers alone never gets to timers and sockets. So this many
// milliseconds after the first command of a turn of the event loop, the answers wait for the next turn, all for the same promise, which keeps
// their order.
const TURN = 2;
const now = performance.now.bind(performance);
let began; // when this turn had its first command
let turn; // resolves in the next one
const begin = () => {
  if (began !== undefined) return;
  began = now();
  setImmediate(() => (began = undefined)).unref();
};
const nextTurn = () => (turn ??= new Promise((yes) => setImmediate(() => {
  turn = undefined;
  yes();
})));

/** A database in a directory. Make one with `MongoClient.connect` or `new MongoClient(...)`, which opens it at its first use. */
class MongoClient extends BaseClient {
  #opening;
  #handle;
  #closed = false;
  constructor(path, options = {}) {
    super(options);
    if (typeof path !== "string" || !path) throw new MongoAPIError("the first argument is the directory of the database");
    if (path.includes("\0")) throw new MongoAPIError("the directory of the database has a zero byte in its name");
    if (/^mongodb(\+srv)?:/.test(path)) throw new MongoAPIError("this package opens a directory; MongoDB's own driver connects to servers");
    this.path = path;
  }
  static connect(path, options) { return new MongoClient(path, options).connect(); }
  /** Opens the database, which is made if it is not there. */
  async connect() {
    if (this.#closed) this.#opening = this.#handle = undefined;
    this.#closed = false;
    this.#opening ??= addon.open(this.path, this.options.transactions ? TRANSACTIONS : 0);
    try {
      this.#handle = await this.#opening;
    } catch (e) {
      this.#opening = undefined;
      throw new MongoError(e.message);
    }
    return this;
  }
  /** Runs one command. `list`: the name of a list of it, and its documents as BSON. */
  async run(db, command, options, list, check = true) {
    if (!this.#handle) {
      if (this.#closed) throw new MongoAPIError("the database is closed");
      await this.connect();
    }
    const sent = this.encode(db, command, options);
    begin();
    let reply = list ? addon.call(this.#handle, sent, list.name, list.docs.length === 1 ? list.docs[0] : Buffer.concat(list.docs)) : addon.call(this.#handle, sent);
    if (!(reply instanceof Uint8Array)) reply = await reply;
    else if (turn || now() - began > TURN) await nextTurn();
    return this.decode(reply, options, check);
  }
  failed(reply) { return reply.code === 91 ? new MongoAPIError(reply.errmsg) : super.failed(reply); } // it was closed meanwhile
  /** Waits until everything written so far is on disk. */
  async flush() {
    if (!this.#handle) await this.connect();
    try {
      await addon.flush(this.#handle);
    } catch (e) {
      await this.run("admin", { ping: 1 }); // its error says why
      throw e;
    }
  }
  async close() {
    if (this.#opening && !this.#closed) {
      await this.#opening.catch(() => {});
      this.#closed = true;
      if (this.#handle) await addon.close(this.#handle);
      this.emit("close");
    }
    this.#closed = true;
  }
  async [Symbol.asyncDispose ?? Symbol.for("Symbol.asyncDispose")]() { await this.close(); }
}

// (one line for each: only so does Node.js find the names for `import { ObjectId } from "kalkidb"`)
exports.MongoClient = MongoClient;
exports.Client = MongoClient;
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
