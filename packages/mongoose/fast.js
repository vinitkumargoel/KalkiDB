// Mongoose stays as it is, and so does MongoDB's driver below it: that one connects, watches the servers and tells of events. Only the
// everyday operations of a collection leave it for the fast client, @kalkidb/client, and only if this file knows all that was asked for.
// Whatever it doesn't know, from sessions to options that a later version may bring, goes the driver's way as before.
"use strict";
const { MongoClient, MongoNetworkError, MongoServerError, MongoServerSelectionError, MongoWaitQueueTimeoutError } = require("@kalkidb/client");

const BATCH = 2000; // documents of each getMore, unless the user says: all that 16 MB hold would be decoded in one go
const PAUSE = 2000; // milliseconds before the next try to open the fast way
const WATCHING = 100; // milliseconds after which a change stream that was asked for has begun to open
const DONE = Symbol.for("kalkidb.mongoose"); // this copy of Mongoose is fast already

// ---- is there a fast way to this server? ----

const SCRAM = ["DEFAULT", "SCRAM-SHA-1", "SCRAM-SHA-256"];
// options of the driver for things that the fast client doesn't have
const ONLY_DRIVER = ["autoEncryption", "autoEncrypter", "serverApi", "loadBalanced", "monitorCommands", "proxyHost", "lookup", "family", "localAddress", "timeoutMS", "pskCallback", "ALPNProtocols"];
const SAME = ["retryReads", "retryWrites", "connectTimeoutMS", "socketTimeoutMS", "serverSelectionTimeoutMS", "waitQueueTimeoutMS", "heartbeatFrequencyMS", "appName"];
const SECURE = ["ca", "cert", "key", "passphrase", "servername", "rejectUnauthorized", "checkServerIdentity", "secureContext", "ciphers", "minVersion", "maxVersion"];

/** What the fast client needs to reach the servers that the driver has found, or a text that says why it can't. */
const wayTo = (client) => {
  const o = client.options;
  const description = client.topology?.description;
  if (!o || !description) return "not connected";
  for (const name of ONLY_DRIVER) if (o[name]) return name;
  const { credentials: c } = o;
  if (c && !SCRAM.includes(c.mechanism)) return `authMechanism ${c.mechanism}`;
  const servers = [...description.servers.values()];
  const hosts = servers.map((s) => s.address);
  if (!hosts.length || hosts.some((h) => h.includes("/"))) return "a socket file";
  const settings = {};
  if (description.type === "Single") {
    if (!["Standalone", "RSPrimary", "Mongos"].includes(servers[0].type)) return `a server of the type ${servers[0].type}`;
    settings.directConnection = true;
  } else if (description.type.startsWith("ReplicaSet")) settings.replicaSet = description.setName;
  // the driver spreads its commands over several routers, the fast client stays with one
  else if (description.type !== "Sharded" || hosts.length > 1) return `servers of the type ${description.type}`;
  for (const name of SAME) if (o[name] !== undefined && o[name] !== null) settings[name] = o[name];
  settings.heartbeatFrequencyMS ||= 10_000;
  if (o.maxPoolSize) settings.maxPoolSize = o.maxPoolSize; // (0: as many as it takes)
  if (c?.username) {
    settings.auth = { username: c.username, password: c.password ?? "" };
    settings.authSource = c.source;
    if (c.mechanism !== "DEFAULT") settings.authMechanism = c.mechanism;
  }
  if (o.tls) {
    settings.tls = true;
    for (const name of SECURE) if (o[name] !== undefined && o[name] !== null) settings[name] = o[name];
    if (!settings.ca && o.tlsCAFile) settings.tlsCAFile = o.tlsCAFile;
    if (!settings.cert && o.tlsCertificateKeyFile) settings.tlsCertificateKeyFile = o.tlsCertificateKeyFile;
    if (o.tlsCRLFile || o.crl) return "tlsCRLFile";
  }
  return { url: `mongodb://${hosts.join(",")}/`, settings };
};

const UNCHECKED = { validation: { utf8: false } };
/** The fast client, with the types of the copy of `bson` that Mongoose has: documents hold the ObjectId that the app compares them to. */
class Fast extends MongoClient {
  constructor(url, settings, BSON) {
    super(url, settings);
    this.BSON = BSON;
  }
  sessionId() { return { id: new this.BSON.UUID() }; }
  encode(db, command, options) {
    command.$db = db;
    return this.BSON.serialize(command, options?.how);
  }
  decode(reply, options, check = true) {
    const r = this.BSON.deserialize(reply, options?.how?.unchecked ? UNCHECKED : undefined);
    if (check && r.ok !== 1) throw this.failed(r);
    return r;
  }
}

/** The fast way of one of the driver's clients. Until it is open, and when its server is gone, the driver does all the work. */
class Way {
  #client;
  #mongo;
  #fast;
  #opening = false;
  #after = 0;
  closed = false;
  watched = -Infinity; // when a change stream was last asked for
  streams = 0; // so many are opening
  why;
  count = 0;
  others = new Map();
  constructor(client, mongo) {
    this.#client = client;
    this.#mongo = mongo;
    this.#open();
  }
  get ready() { return this.#fast?.connected === true; }
  /** The fast client if it can take a command now. */
  get fast() {
    if (this.#fast?.connected) return this.#fast;
    this.#open();
    return undefined;
  }
  #open() {
    if (this.#opening || this.closed || this.why || performance.now() < this.#after) return;
    if (!this.#fast) {
      try {
        const way = wayTo(this.#client);
        if (way === "not connected") return;
        if (typeof way === "string") return void (this.why = way);
        this.#fast = new Fast(way.url, way.settings, this.#mongo.BSON);
      } catch (e) {
        return void (this.why = e.message); // an option that the fast client doesn't take
      }
    }
    this.#opening = true;
    this.#fast.connect().catch((e) => {
      this.#after = performance.now() + PAUSE;
      // the servers may have moved: the driver knows where, so begin anew
      this.#fast?.close().catch(() => {});
      this.#fast = undefined;
      if (e instanceof MongoServerError) this.why = e.message; // the driver may sign in where this can't, and trying again won't help
    }).finally(() => (this.#opening = false));
  }
  other(why) {
    this.others.set(why, (this.others.get(why) ?? 0) + 1);
    return undefined;
  }
  async close() {
    this.closed = true;
    const fast = this.#fast;
    this.#fast = undefined;
    await fast?.close();
  }
  /** Runs a command. Its errors are of the driver's classes. */
  async run(fast, db, command, how, list) {
    this.count++;
    let reply;
    try {
      reply = await fast.run(db, command, { how }, list);
    } catch (e) {
      throw this.#translate(e);
    }
    if (reply.writeConcernError) throw new this.#mongo.MongoWriteConcernError(reply);
    return reply;
  }
  #translate(e) {
    const m = this.#mongo;
    if (e instanceof MongoServerError) return e.errorResponse.writeConcernError ? new m.MongoWriteConcernError(e.errorResponse) : new m.MongoServerError(e.errorResponse);
    if (e instanceof MongoServerSelectionError) return new m.MongoServerSelectionError(e.message, this.#client.topology?.description);
    if (e instanceof MongoNetworkError) {
      if (this.closed && m.MongoClientClosedError) return new m.MongoClientClosedError();
      return new m.MongoNetworkError(e.message, { cause: e.cause });
    }
    if (e instanceof MongoWaitQueueTimeoutError) return Object.defineProperty(new m.MongoDriverError(e.message), "name", { value: "MongoWaitQueueTimeoutError" });
    return e;
  }
}

// ---- what a collection asks for ----

const isObject = (v) => v !== null && typeof v === "object";
const PRIMARY = ["primary", "primaryPreferred"]; // the fast way is open only while there is a primary
const onPrimary = (p) => p === undefined || p === null || PRIMARY.includes(p.mode ?? p);

/** What goes for all operations of a collection, or a text that says why it has no fast way. */
const profileOf = (coll) => {
  const b = coll.bsonOptions;
  if (b.raw || b.useBigInt64 || b.promoteLongs === false || b.promoteValues === false || b.promoteBuffers || b.bsonRegExp || Object.keys(b.fieldsAsRaw ?? {}).length) return "BSON options";
  if (!onPrimary(coll.readPreference)) return "readPreference";
  const w = coll.writeConcern && concern(coll.writeConcern);
  if (w === false) return "writeConcern";
  if (coll.db.options?.forceServerObjectId || coll.client.options?.forceServerObjectId) return "forceServerObjectId";
  return { db: coll.dbName, name: coll.collectionName, how: { ignoreUndefined: b.ignoreUndefined === true, serializeFunctions: b.serializeFunctions === true, unchecked: b.enableUtf8Validation === false }, writeConcern: w || undefined, readConcern: coll.readConcern?.level ? { level: coll.readConcern.level } : undefined, newId: () => coll.s.pkFactory.createPk() };
};
/** A write concern as the server takes it, or false for one that is the driver's business. */
const concern = ({ w, j, journal, wtimeout, wtimeoutMS, fsync }) => {
  if (w === 0 || fsync !== undefined && fsync !== null) return false;
  const c = {};
  if (w !== undefined && w !== null) c.w = w;
  if ((wtimeout ??= wtimeoutMS) !== undefined && wtimeout !== null) c.wtimeout = wtimeout;
  if ((j ??= journal) !== undefined && j !== null) c.j = j;
  return Object.keys(c).length ? c : undefined;
};

/** An order as the server takes it, or false for a form that is left to the driver. */
const order = (sort) => {
  const to = new Map();
  for (const [k, d] of sort instanceof Map ? sort : Object.entries(sort)) {
    if (d !== 1 && d !== -1 && !(isObject(d) && typeof d.$meta === "string")) return false;
    to.set(k, d);
  }
  return to.size ? to : undefined;
};
const some = (v) => isObject(v) && !Array.isArray(v);
const isTrue = (v) => typeof v === "boolean";
// What each option looks like that goes the fast way, by its name. The rest goes the driver's.
const CHECKS = {
  projection: some, collation: some, let: some, arrayFilters: Array.isArray,
  hint: (v) => typeof v === "string" || some(v),
  sort: (v) => some(v) && order(v) !== false,
  skip: (v) => typeof v === "number", limit: (v) => typeof v === "number" && v >= 0, batchSize: (v) => typeof v === "number" && v > 0, maxTimeMS: (v) => typeof v === "number",
  comment: () => true, upsert: isTrue, allowDiskUse: isTrue, bypassDocumentValidation: isTrue, includeResultMetadata: isTrue, singleBatch: isTrue,
  returnDocument: (v) => v === "after" || v === "before",
  // for all operations
  readPreference: onPrimary,
  readConcern: (v) => some(v) && typeof v.level === "string",
  writeConcern: (v) => some(v) && concern(v) !== false,
  // these say what the driver does anyway
  raw: (v) => v === false, promoteLongs: (v) => v === true, promoteValues: (v) => v === true, promoteBuffers: (v) => v === false, useBigInt64: (v) => v === false, bsonRegExp: (v) => v === false, omitMaxTimeMS: (v) => v === false, 
  fieldsAsRaw: (v) => isObject(v) && !Object.keys(v).length,
  ignoreUndefined: isTrue, serializeFunctions: isTrue, enableUtf8Validation: isTrue,
};
const COMMON = ["omitMaxTimeMS", "readPreference", "readConcern", "writeConcern", "comment", "raw", "promoteLongs", "promoteValues", "promoteBuffers", "useBigInt64", "bsonRegExp", "enableUtf8Validation", "fieldsAsRaw", "ignoreUndefined", "serializeFunctions"];
const takes = (...names) => new Set([...COMMON, ...names]);
// Mongoose hands its own options on to the driver, which doesn't know them
const MONGOOSES = new Set(["lean", "strict", "strictQuery", "timestamps", "runValidators", "setDefaultsOnInsert", "overwriteDiscriminatorKey", "overwriteImmutable", "sanitizeProjection", "sanitizeFilter", "translateAliases", "schemaLevelProjections", "middleware", "new", "returnOriginal", "defaults", "validateBeforeSave", "validateModifiedOnly", "pathsToSave", "perDocumentLimit",
  "overwrite", "multi", "requireFilter", "retainNullValues", "strictPopulate", "minimize", "getters", "clone", "_deferPopulate", "_leanTransform", "__subdocs"]);

/** The first option, if there is one, that `names` or CHECKS don't cover. */
const unknown = (options, names) => {
  for (const k in options) {
    const v = options[k];
    if (v === undefined || (v === null && k !== "comment")) continue;
    if (names.has(k) ? !CHECKS[k](v) : !MONGOOSES.has(k)) return k;
  }
  return undefined;
};
const put = (to, options, names) => {
  if (options) for (const n of names) if (options[n] !== undefined && options[n] !== null) to[n] = options[n];
  return to;
};
/** How this operation writes BSON and reads it. */
const howOf = ({ how }, o) => {
  if (!o || (o.ignoreUndefined === undefined && o.serializeFunctions === undefined && o.enableUtf8Validation === undefined)) return how;
  return { ignoreUndefined: o.ignoreUndefined ?? how.ignoreUndefined, serializeFunctions: o.serializeFunctions ?? how.serializeFunctions, unchecked: o.enableUtf8Validation === undefined ? how.unchecked : !o.enableUtf8Validation };
};
const reads = (command, p, o) => {
  const c = o?.readConcern ? { level: o.readConcern.level } : p.readConcern;
  if (c) command.readConcern = c;
  return command;
};
const writes = (command, p, o) => {
  const c = o?.writeConcern ? concern(o.writeConcern) : p.writeConcern;
  if (c) command.writeConcern = c;
  return command;
};
const isFilter = (f) => some(f) && f._bsontype === undefined;
/** Has this an operator first, as an update has to, and a replacement must not? As the driver looks at it. */
const operates = (u) => (Array.isArray(u) ? u.some(operates) : isObject(u) && Object.keys(u)[0]?.[0] === "$");
const isUpdate = (u, how) => operates(u) && !(how.ignoreUndefined && Object.values(u).every((v) => v === undefined));

const TAKES = {
  findOne: takes("projection", "sort", "skip", "hint", "collation", "maxTimeMS", "let", "allowDiskUse"),
  find: takes("projection", "sort", "skip", "limit", "batchSize", "hint", "collation", "maxTimeMS", "let", "allowDiskUse", "singleBatch"),
  aggregate: takes("batchSize", "hint", "collation", "maxTimeMS", "let", "allowDiskUse"),
  countDocuments: takes("skip", "limit", "hint", "collation", "maxTimeMS"),
  estimatedDocumentCount: takes("maxTimeMS"),
  distinct: takes("hint", "collation", "maxTimeMS"),
  insertOne: takes("bypassDocumentValidation"),
  updateOne: takes("upsert", "sort", "arrayFilters", "collation", "hint", "let", "bypassDocumentValidation"),
  updateMany: takes("upsert", "arrayFilters", "collation", "hint", "let", "bypassDocumentValidation"),
  delete: takes("collation", "hint", "let"),
  findOneAndUpdate: takes("projection", "sort", "upsert", "returnDocument", "includeResultMetadata", "arrayFilters", "collation", "hint", "let", "bypassDocumentValidation", "maxTimeMS"),
  findOneAndReplace: takes("projection", "sort", "upsert", "returnDocument", "includeResultMetadata", "collation", "hint", "let", "bypassDocumentValidation", "maxTimeMS"),
  findOneAndDelete: takes("projection", "sort", "includeResultMetadata", "collation", "hint", "let", "maxTimeMS"),
};
const FIND = ["projection", "hint", "skip", "limit", "batchSize", "singleBatch", "comment", "maxTimeMS", "let", "allowDiskUse", "collation"];

module.exports.speedUp = (mongoose) => {
  if (!(Number(mongoose.version.split(".")[0]) >= 8)) throw new Error(`@kalkidb/mongoose is for Mongoose 8 and 9, and this is ${mongoose.version}`);
  const mongo = mongoose.mongo;
  if (mongo.MongoClient.prototype[DONE]) return;
  const ways = new WeakMap(); // of the driver's clients that Mongoose has
  const profiles = new WeakMap(); // of its collections
  Object.defineProperty(mongo.MongoClient.prototype, DONE, { value: ways });

  /** The profile and the fast client for an operation, or undefined if it goes the driver's way. */
  const ask = (way, coll, options, names) => {
    const fast = way.fast;
    if (!fast) return way.other(way.why ?? "not open yet");
    if (way.streams || performance.now() < way.watched + WATCHING) return way.other("a change stream opens");
    let p = profiles.get(coll);
    if (p === undefined) profiles.set(coll, (p = profileOf(coll)));
    if (typeof p === "string") return way.other(p);
    const k = unknown(options, names);
    if (k !== undefined) return way.other(k);
    return { way, fast, p };
  };
  const refused = (error) => new mongo.MongoServerError(error);

  const update = (multi, replaces) => (way, coll, [filter, u, options]) => {
    const to = ask(way, coll, options, multi ? TAKES.updateMany : TAKES.updateOne);
    if (!to) return undefined;
    const { p } = to;
    const how = howOf(p, options);
    if (!isObject(filter) || !isObject(u) || (replaces ? operates(u) : !isUpdate(u, how))) return way.other("arguments");
    const s = put({ q: filter, u }, options, ["upsert", "arrayFilters", "collation", "hint"]);
    if (multi) s.multi = true;
    if (options?.sort) s.sort = order(options.sort);
    const c = writes(put({ update: p.name }, options, ["bypassDocumentValidation", "let", "comment"]), p, options);
    return (async () => {
      const r = await way.run(to.fast, p.db, c, how, { name: "updates", docs: [mongo.BSON.serialize(s, how)], once: !multi, filter });
      if (r.writeErrors) throw refused(r.writeErrors[0]);
      const made = r.upserted?.length ?? 0;
      return { acknowledged: true, modifiedCount: r.nModified ?? r.n, upsertedId: made ? r.upserted[0]._id : null, upsertedCount: made, matchedCount: made ? 0 : r.n };
    })();
  };
  const remove = (limit) => (way, coll, [filter = {}, options]) => {
    const to = ask(way, coll, options, TAKES.delete);
    if (!to) return undefined;
    if (!isObject(filter)) return way.other("arguments");
    const { p } = to;
    const how = howOf(p, options);
    const c = writes(put({ delete: p.name }, options, ["let", "comment"]), p, options);
    return (async () => {
      const r = await way.run(to.fast, p.db, c, how, { name: "deletes", docs: [mongo.BSON.serialize(put({ q: filter, limit }, options, ["collation", "hint"]), how)], once: limit === 1, filter });
      if (r.writeErrors) throw refused(r.writeErrors[0]);
      return { acknowledged: true, deletedCount: r.n };
    })();
  };
  const findAnd = (way, coll, names, filter, what, options) => {
    const to = ask(way, coll, options, names);
    if (!to) return undefined;
    if (!isObject(filter)) return way.other("arguments");
    const { p } = to;
    const how = howOf(p, options);
    const { update: u } = what;
    if (u !== undefined && (!isObject(u) || (names === TAKES.findOneAndReplace ? operates(u) : !isUpdate(u, how)))) return way.other("arguments");
    const c = { findAndModify: p.name, query: filter, remove: false, new: options?.returnDocument === "after", upsert: options?.upsert === true, ...what };
    if (options?.sort) {
      const sort = order(options.sort);
      if (sort) c.sort = sort;
    }
    if (options?.projection) c.fields = options.projection;
    put(c, options, ["maxTimeMS", "let", "comment", "collation", "hint", "arrayFilters"]);
    if (options?.bypassDocumentValidation) c.bypassDocumentValidation = true;
    return way.run(to.fast, p.db, writes(c, p, options), how).then((r) => (options?.includeResultMetadata ? r : r.value ?? null));
  };

  /** By the name of a method: gives the promise that the driver would, or undefined if the driver has to do it. */
  const METHODS = {
    findOne: (way, coll, [filter = {}, options]) => {
      const to = ask(way, coll, options, TAKES.findOne);
      if (!to) return undefined;
      if (!isFilter(filter)) return way.other("arguments");
      const { p } = to;
      const c = { find: p.name, filter };
      if (options) {
        put(c, options, FIND);
        const sort = options.sort && order(options.sort);
        if (sort) c.sort = sort;
      }
      c.limit = 1;
      c.singleBatch = true;
      return way.run(to.fast, p.db, reads(c, p, options), howOf(p, options)).then((r) => r.cursor.firstBatch[0] ?? null);
    },
    countDocuments: (way, coll, [filter = {}, options]) => {
      const to = ask(way, coll, options, TAKES.countDocuments);
      if (!to) return undefined;
      const { p } = to;
      const pipeline = [{ $match: filter }];
      if (typeof options?.skip === "number") pipeline.push({ $skip: options.skip });
      if (typeof options?.limit === "number") pipeline.push({ $limit: options.limit });
      pipeline.push({ $group: { _id: 1, n: { $sum: 1 } } });
      const c = put({ aggregate: p.name, pipeline, cursor: {} }, options, ["hint", "collation", "maxTimeMS", "comment"]);
      return way.run(to.fast, p.db, reads(c, p, options), howOf(p, options)).then((r) => r.cursor.firstBatch[0]?.n ?? 0);
    },
    estimatedDocumentCount: (way, coll, [options]) => {
      const to = ask(way, coll, options, TAKES.estimatedDocumentCount);
      if (!to) return undefined;
      const { p } = to;
      return way.run(to.fast, p.db, reads(put({ count: p.name }, options, ["maxTimeMS", "comment"]), p, options), howOf(p, options)).then((r) => r.n ?? 0);
    },
    distinct: (way, coll, [key, query = {}, options]) => {
      const to = ask(way, coll, options, TAKES.distinct);
      if (!to) return undefined;
      const { p } = to;
      return way.run(to.fast, p.db, reads(put({ distinct: p.name, key, query }, options, ["hint", "collation", "maxTimeMS", "comment"]), p, options), howOf(p, options)).then((r) => r.values);
    },
    insertOne: (way, coll, [doc, options]) => {
      const to = ask(way, coll, options, TAKES.insertOne);
      if (!to) return undefined;
      if (!some(doc)) return way.other("arguments");
      const { p } = to;
      if (doc._id === undefined || doc._id === null) doc._id = p.newId();
      const how = howOf(p, options);
      const c = writes(put({ insert: p.name }, options, ["bypassDocumentValidation", "comment"]), p, options);
      return (async () => {
        const r = await way.run(to.fast, p.db, c, how, { name: "documents", docs: [mongo.BSON.serialize(doc, how)], once: true });
        if (r.writeErrors) throw refused(r.writeErrors[0]);
        return { acknowledged: true, insertedId: doc._id };
      })();
    },
    updateOne: update(false, false),
    updateMany: update(true, false),
    replaceOne: update(false, true),
    deleteOne: remove(1),
    deleteMany: remove(0),
    findOneAndUpdate: (way, coll, [filter, u, options]) => findAnd(way, coll, TAKES.findOneAndUpdate, filter, { update: u ?? null }, options),
    findOneAndReplace: (way, coll, [filter, u, options]) => findAnd(way, coll, TAKES.findOneAndReplace, filter, { update: u ?? null }, options),
    findOneAndDelete: (way, coll, [filter, options]) => findAnd(way, coll, TAKES.findOneAndDelete, filter, { remove: true }, options),
  };
  /** Puts a method in the place of one, with the same name and number of arguments. */
  const replace = (proto, name, make) => {
    const before = proto[name];
    const { [name]: method } = make(before);
    Object.defineProperty(method, "length", { value: before.length, configurable: true });
    Object.defineProperty(proto, name, { value: method, writable: true, configurable: true, enumerable: false });
  };
  for (const [name, fast] of Object.entries(METHODS)) {
    replace(mongo.Collection.prototype, name, (before) => ({
      async [name](...args) {
        const way = ways.get(this.client);
        return (way && fast(way, this, args)) ?? before.apply(this, args);
      },
    }));
  }

  // Programs open a change stream and write at once. By the driver's way both take as long, by the fast one the write would always be first,
  // and the stream never tell of it
  let patched = false;
  for (const c of [mongo.Collection, mongo.Db, mongo.MongoClient]) {
    replace(c.prototype, "watch", (before) => ({
      watch(...args) {
        const stream = before.apply(this, args);
        const way = ways.get(this instanceof mongo.MongoClient ? this : this.client);
        if (way) way.watched = performance.now();
        const proto = stream.cursor && Object.getPrototypeOf(stream.cursor); // of a class that the driver doesn't export
        if (!patched && proto && Object.hasOwn(proto, "_initialize")) {
          patched = true;
          replace(proto, "_initialize", (open) => ({
            async _initialize(...args) {
              const way = ways.get(this.client);
              if (way) way.streams++;
              try {
                return await open.apply(this, args);
              } finally {
                if (way) way.streams--;
              }
            },
          }));
        }
        return stream;
      },
    }));
  }

  // A cursor knows its collection only by name, so those of find and aggregate are remembered
  const from = new WeakMap();
  for (const name of ["find", "aggregate"]) {
    replace(mongo.Collection.prototype, name, (before) => ({
      [name](...args) {
        const cursor = before.apply(this, args);
        if (ways.has(this.client)) from.set(cursor, this);
        return cursor;
      },
    }));
  }
  /** The command of a cursor that has not begun, as its owner has set it up by now. */
  const commandOf = {
    find: (way, coll, cursor) => {
      const o = { ...cursor.findOptions, ...cursor.cursorOptions };
      const to = ask(way, coll, o, TAKES.find);
      if (!to) return undefined;
      const { cursorFilter: filter } = cursor;
      if (!isFilter(filter)) return way.other("arguments");
      const c = put({ find: to.p.name, filter }, o, FIND);
      const sort = o.sort && order(o.sort);
      if (sort) c.sort = sort;
      if (o.batchSize !== undefined && o.batchSize === o.limit) c.batchSize++; // so that the server closes the cursor at once
      return { ...to, o, c };
    },
    aggregate: (way, coll, cursor) => {
      const o = { ...cursor.aggregateOptions, ...cursor.cursorOptions };
      const to = ask(way, coll, o, TAKES.aggregate);
      if (!to) return undefined;
      const { pipeline } = cursor;
      if (!Array.isArray(pipeline) || pipeline.some((s) => !isObject(s) || "$out" in s || "$merge" in s)) return way.other("$out or $merge");
      return { ...to, o, c: put({ aggregate: to.p.name, pipeline, cursor: o.batchSize ? { batchSize: o.batchSize } : {} }, o, ["allowDiskUse", "hint", "let", "comment", "collation", "maxTimeMS"]) };
    },
  };
  const all = async (cursor, { way, fast, p, o, c }) => {
    const how = howOf(p, o);
    try {
      let { cursor: { firstBatch: docs, id } } = await way.run(fast, p.db, reads(c, p, o), how);
      let copied = false;
      while (Number(id) !== 0) {
        const left = o.limit ? o.limit - docs.length : Infinity;
        const more = { getMore: mongo.BSON.Long.fromValue(id), collection: p.name, batchSize: Math.min(o.batchSize ?? BATCH, left) };
        if (o.comment !== undefined) more.comment = o.comment;
        const { cursor: next } = await way.run(fast, p.db, more, how);
        if (!copied) {
          docs = docs.slice();
          copied = true;
        }
        for (const d of next.nextBatch) docs.push(d);
        id = next.id;
      }
      if (cursor.transform) for (let i = 0; i < docs.length; i++) docs[i] = await cursor.transformDocument(docs[i]);
      return docs;
    } finally {
      // for the driver it has run to its end now: it can be rewound, and its listeners hear that it is closed
      cursor.initialized = true;
      cursor.cursorId = new mongo.BSON.Long(0);
      await cursor.close();
    }
  };
  for (const [name, proto] of [["find", mongo.FindCursor.prototype], ["aggregate", mongo.AggregationCursor.prototype]]) {
    replace(proto, "toArray", (before) => ({
      async toArray() {
        const coll = from.get(this);
        const way = coll && ways.get(coll.client);
        const fresh = way && this.id === undefined && !this.closed && !this.initialized && !this.cursorSession && !this.signal && !this.bufferedCount();
        const to = fresh && commandOf[name](way, coll, this);
        return to ? all(this, to) : before.call(this);
      },
    }));
  }

  // ---- when a connection opens and closes ----

  replace(mongo.MongoClient.prototype, "close", (before) => ({
    async close(...args) {
      const way = ways.get(this);
      if (way) {
        ways.delete(this);
        await way.close();
      }
      return before.apply(this, args);
    },
  }));
  replace(mongoose.Connection.prototype, "onOpen", (before) => ({
    onOpen(...args) {
      const { client } = this;
      if (client instanceof mongo.MongoClient && !ways.has(client)) ways.set(client, new Way(client, mongo));
      return before.apply(this, args);
    },
  }));
};

module.exports.status = (connection) => {
  const client = connection.getClient();
  const way = client?.[DONE]?.get(client);
  return { ready: way?.ready === true, why: way ? way.why : "no connection", fast: way?.count ?? 0, driver: Object.fromEntries(way?.others ?? []) };
};
