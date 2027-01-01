// Made from packages/node/driver.js by build.js: change that one.
// The classes, methods and results of MongoDB's driver, for commands that go any way: this package gives them to a library, and
// packages/http sends them over HTTP. It uses nothing of Node.js, so that it runs in other places too; packages/http/build.js copies it.
"use strict";
/** `most` and `much`: the documents or statements, and the bytes of them, that one command takes. */
module.exports = ({ BSON, EventEmitter, randomUUID, most, much }) => {
const { Long, ObjectId, UUID } = BSON;
// documents of each getMore of toArray, unless the user says: all that 16 MB hold would be decoded in one go
const BATCH = 2000;
const SERIALIZE = ["ignoreUndefined", "serializeFunctions", "checkKeys"];
const DESERIALIZE = ["promoteLongs", "promoteValues", "promoteBuffers", "useBigInt64", "bsonRegExp", "raw"];
// options that say how a command is carried out: they are no fields of a collection or an index that it makes. A list of what to
// take out, so that options which this package doesn't know go on to the database.
const NOT_FIELDS = ["session", "writeConcern", "w", "j", "journal", "wtimeout", "wtimeoutMS", "readPreference", "fieldsAsRaw", "signal", "enableUtf8Validation", ...SERIALIZE, ...DESERIALIZE];
const NOT_INDEX_FIELDS = [...NOT_FIELDS, "comment", "maxTimeMS", "commitQuorum"];

class MongoError extends Error {
  constructor(message, more) {
    super(message);
    this.errorLabels = [];
    Object.assign(this, more);
  }
  get name() { return "MongoError"; }
  hasErrorLabel(label) { return this.errorLabels.includes(label); }
}
/** Wrong use, found before anything ran. */
class MongoAPIError extends MongoError {
  get name() { return "MongoAPIError"; }
}
/** A command that the database refused or could not carry out. */
class MongoServerError extends MongoError {
  constructor(reply) {
    const { errmsg, errorLabels, ok, $clusterTime, operationTime, ...more } = reply;
    super(errmsg ?? reply.message, { ...more, errorLabels: errorLabels ?? [], errorResponse: reply });
  }
  get name() { return "MongoServerError"; }
}
/** Some statements of insertMany or bulkWrite failed; `result` says what was done, `writeErrors` what was not. */
class MongoBulkWriteError extends MongoServerError {
  constructor(result, errors, places) {
    super({ errmsg: errors[0].errmsg, code: errors[0].code });
    this.result = result;
    this.writeErrors = errors.map((e, i) => ({ ...e, index: places[i], err: e }));
  }
  get name() { return "MongoBulkWriteError"; }
  get insertedCount() { return this.result.insertedCount; }
  get matchedCount() { return this.result.matchedCount; }
  get modifiedCount() { return this.result.modifiedCount; }
  get deletedCount() { return this.result.deletedCount; }
  get upsertedCount() { return this.result.upsertedCount; }
  get insertedIds() { return this.result.insertedIds; }
  get upsertedIds() { return this.result.upsertedIds; }
}

const pick = (from, names) => {
  const to = {};
  for (const n of names) if (from?.[n] !== undefined) to[n] = from[n];
  return to;
};
/** Copies the options that a command knows by the same name. */
const put = (to, options, names) => {
  if (options) for (const n of names) if (options[n] !== undefined && options[n] !== null) to[n] = options[n];
  return to;
};
const without = (from, names) => Object.fromEntries(Object.entries(from).filter(([n]) => !names.includes(n)));
/** A read concern may be given as its level alone. */
const levelled = (command) => {
  if (typeof command.readConcern === "string") command.readConcern = { level: command.readConcern };
  return command;
};
const WAYS = ["asc", "desc", "ascending", "descending"];
const INDEX_WAYS = [...WAYS, "2d", "2dsphere", "text"]; // as in the driver, where "hashed" in a list is a field
/** An order or the fields of an index, in any of the forms that the driver takes. `ways`: the words that can follow a field. */
const keys = (k, direction = 1, ways = WAYS) => {
  const way = (d) => ({ asc: 1, ascending: 1, 1: 1, desc: -1, descending: -1, "-1": -1 })[d] ?? d;
  if (typeof k === "string") return new Map([[k, way(direction)]]);
  if (k instanceof Map) return new Map([...k].map(([f, d]) => [f, way(d)]));
  if (!Array.isArray(k)) return new Map(Object.entries(k).map(([f, d]) => [f, way(d)]));
  if (k.length === 2 && typeof k[0] === "string" && (typeof k[1] === "number" || ways.includes(k[1]))) return new Map([[k[0], way(k[1])]]);
  return new Map(k.flatMap((x) => (typeof x === "string" ? [[x, 1]] : Array.isArray(x) ? [[x[0], way(x[1] ?? 1)]] : [...keys(x)])));
};
const hint = (h) => (h === undefined || typeof h === "string" ? h : keys(h));
const isUpdate = (u) => Array.isArray(u) || (u && Object.keys(u).length > 0 && Object.keys(u).every((k) => k[0] === "$"));
const concernOf = (o) => {
  let c = o?.writeConcern;
  if (o && (o.w !== undefined || o.j !== undefined || o.journal !== undefined)) c = { ...c, ...pick(o, ["w", "j"]), ...(o.journal === undefined ? {} : { j: o.journal }) };
  if (c?.wtimeoutMS !== undefined) c = { ...without(c, ["wtimeoutMS"]), wtimeout: c.wtimeoutMS }; // the server knows it by its older name
  return c && Object.keys(c).length ? c : undefined;
};

/** What there is of a client whichever way its commands go: `run(db, command, options, list, check)`, which a package adds, carries out one.
 * `list`: the name of a list of the command, its documents as BSON, whether the command can be sent `once` more, whether `more` follow, and the
 * `filter` of a single statement. An error with `resumable` means that a change stream can go on where it was. */
class BaseClient extends EventEmitter {
  constructor(options) {
    super();
    this.options = options;
    this.write = { ignoreUndefined: false, ...pick(options, SERIALIZE) }; // as in the driver: undefined is stored as null
    this.read = pick(options, DESERIALIZE);
    this.writeConcern = concernOf(options);
    this.idle = []; // what sessions that have ended leave to the next ones: the database remembers each name that it has seen for a while
  }
  /** A command as BSON, once it knows its database and session. */
  encode(db, command, options) {
    command.$db = db;
    options?.session?.apply(this, command);
    return BSON.serialize(command, SERIALIZE.some((n) => options?.[n] !== undefined) ? { ...this.write, ...pick(options, SERIALIZE) } : this.write);
  }
  /** The error for a reply that says so. */
  failed(reply) { return new MongoServerError(reply); }
  /** A reply, or the error that it is. */
  decode(reply, options, check = true) {
    const read = DESERIALIZE.some((n) => options?.[n] !== undefined) ? { ...this.read, ...pick(options, DESERIALIZE) } : { ...this.read };
    if (read.raw) read.fieldsAsRaw = { firstBatch: true, nextBatch: true };
    const r = BSON.deserialize(reply, read);
    // without promoteValues numbers are objects, which are never falsy
    if (check && Number(r.ok) !== 1) {
      const e = read.promoteValues === false ? BSON.deserialize(reply) : r;
      throw this.failed(e);
    }
    return r;
  }
  db(name = "test", options) { return new Db(this, name, options); }
  startSession(options) { return new ClientSession(this, options); }
  async withSession(options, f) {
    if (typeof options === "function") [options, f] = [undefined, options];
    const s = this.startSession(options);
    try {
      return await f(s);
    } finally {
      await s.endSession();
    }
  }
  /** The changes in all databases. Needs the option `transactions`. */
  watch(pipeline = [], options = {}) { return new ChangeStream(this, "admin", 1, { allChangesForCluster: true }, pipeline, options); }
}

class Db {
  constructor(client, name, options) {
    if (typeof name !== "string" || !name || /[/\\. "$\0]/.test(name)) throw new MongoAPIError(`'${name}' cannot be the name of a database`);
    this.client = client;
    this.databaseName = this.namespace = name;
    this.writeConcern = concernOf(options) ?? client.writeConcern;
  }
  collection(name, options) { return new Collection(this, name, options); }
  command(command, options) { return this.client.run(this.databaseName, { ...command }, options); }
  admin() {
    const db = this.client.db("admin");
    return {
      command: (c, o) => db.command(c, o), ping: () => db.command({ ping: 1 }), serverStatus: () => db.command({ serverStatus: 1 }), buildInfo: () => db.command({ buildInfo: 1 }),
      listDatabases: (o) => db.command(put({ listDatabases: 1 }, o, ["filter", "nameOnly"]), o), validateCollection: (name, o) => this.command({ validate: name, ...o }),
    };
  }
  stats(options) { return this.command(put({ dbStats: 1 }, options, ["scale"]), options); }
  async createCollection(name, options = {}) {
    sure(await this.client.run(this.databaseName, concerned({ create: name, ...without(options, [...NOT_FIELDS, "readConcern"]) }, options, this), options));
    // the collection gets what goes for its commands, not the session nor what only describes it
    return this.collection(name, pick(options, ["writeConcern", "w", "j", "journal", "readConcern", ...SERIALIZE, ...DESERIALIZE]));
  }
  listCollections(filter = {}, options = {}) { return new Cursor(this, null, put({ listCollections: 1, filter, cursor: {} }, options, ["nameOnly", "authorizedCollections", "comment"]), options); }
  async collections(options) { return (await this.listCollections({}, { ...options, nameOnly: true }).toArray()).map((c) => this.collection(c.name)); }
  async dropCollection(name, options) {
    sure(await this.client.run(this.databaseName, concerned({ drop: name }, options, this), options));
    return true;
  }
  async dropDatabase(options) {
    sure(await this.client.run(this.databaseName, concerned({ dropDatabase: 1 }, options, this), options));
    return true;
  }
  renameCollection(from, to, options) { return this.collection(from).rename(to, options); }
  createIndex(name, spec, options) { return this.collection(name).createIndex(spec, options); }
  aggregate(pipeline = [], options = {}) { return aggregate(this, 1, pipeline, options); }
  /** The changes in this database. Needs the option `transactions`. */
  watch(pipeline = [], options = {}) { return new ChangeStream(this.client, this.databaseName, 1, {}, pipeline, options); }
}

/** Adds the write concern, which in a transaction only the commit has. */
const concerned = (command, options, of) => {
  const c = concernOf(options) ?? of.writeConcern;
  if (c && !options?.session?.inTransaction()) command.writeConcern = c;
  return command;
};
const aggregate = (of, coll, pipeline, options) => {
  if (!Array.isArray(pipeline)) throw new MongoAPIError("a pipeline is an array of stages");
  const c = put({ aggregate: coll, pipeline, cursor: options.batchSize === undefined ? {} : { batchSize: options.batchSize } }, options, ["allowDiskUse", "maxTimeMS", "bypassDocumentValidation", "collation", "comment", "let", "readConcern"]);
  levelled(c);
  if (options.hint) c.hint = hint(options.hint);
  const end = pipeline.at(-1);
  if (options.out) c.pipeline = [...pipeline, { $out: options.out }];
  if (options.out || (end && ("$out" in end || "$merge" in end))) concerned(c, options, of);
  return new AggregationCursor(of.db ?? of, coll === 1 ? null : of, c, options);
};

const WRITE = ["bypassDocumentValidation", "comment", "let"];
class Collection {
  constructor(db, name, options) {
    if (typeof name !== "string" || !name || /\0|\.\.|^\.|\.$/.test(name)) throw new MongoAPIError(`'${name}' cannot be the name of a collection`);
    this.db = db;
    this.client = db.client;
    this.dbName = db.databaseName;
    this.collectionName = name;
    this.namespace = `${this.dbName}.${name}`;
    this.options_ = options;
    this.writeConcern = concernOf(options) ?? db.writeConcern;
  }
  #run(command, options, list) { return this.client.run(this.dbName, command, this.options_ ? { ...this.options_, ...options } : options, list); }
  #bson(doc, options) { return BSON.serialize(doc, { ...this.client.write, ...pick(this.options_, SERIALIZE), ...pick(options, SERIALIZE) }); }

  // ---- writing ----

  async insertOne(doc, options) {
    if (!doc || typeof doc !== "object") throw new MongoAPIError("a document is needed");
    doc._id ??= new ObjectId();
    single(await this.#run(concerned(put({ insert: this.collectionName }, options, WRITE), options, this), options, { name: "documents", docs: [this.#bson(doc, options)], once: true }));
    return { acknowledged: true, insertedId: doc._id };
  }
  async insertMany(docs, options = {}) {
    if (!Array.isArray(docs) || !docs.length) throw new MongoAPIError("insertMany needs an array of at least one document");
    const r = await this.bulkWrite(docs.map((document) => ({ insertOne: { document } })), options);
    return { acknowledged: true, insertedCount: r.insertedCount, insertedIds: r.insertedIds };
  }
  async bulkWrite(operations, options = {}) {
    if (!Array.isArray(operations) || !operations.length) throw new MongoAPIError("bulkWrite needs an array of at least one operation");
    const ordered = options.ordered !== false;
    const result = new BulkWriteResult();
    const steps = operations.map((o, i) => statement(o, i, result));
    // one command does one kind of thing: in order, as many as follow each other
    const runs = [];
    if (ordered) steps.forEach((s, i) => (runs.at(-1)?.kind === s.kind ? runs.at(-1).at.push(i) : runs.push({ kind: s.kind, at: [i] })));
    else for (const kind of ["insert", "update", "delete"]) runs.push({ kind, at: steps.flatMap((s, i) => (s.kind === kind ? [i] : [])) });
    const errors = [];
    const places = [];
    const ids = result.insertedIds;
    all: for (const { kind, at } of runs) {
      for (let from = 0; from < at.length; ) {
        const docs = [];
        let size = 0;
        while (from + docs.length < at.length && docs.length < most) {
          const d = this.#bson(steps[at[from + docs.length]].doc, options);
          if (docs.length && size + d.length > much) break;
          docs.push(d);
          size += d.length;
        }
        const c = put({ [kind]: this.collectionName, ordered }, options, kind === "insert" ? ["bypassDocumentValidation", "comment"] : kind === "delete" ? ["let", "comment"] : WRITE);
        const name = { insert: "documents", update: "updates", delete: "deletes" }[kind];
        const r = await this.#run(concerned(c, options, this), options, { name, docs, once: at.slice(from, from + docs.length).every((i) => once(steps[i])), more: from + docs.length < at.length || at !== runs.at(-1).at });
        result.add(kind, r, (i) => at[from + i]);
        for (const e of r.writeErrors ?? []) {
          errors.push(e);
          places.push(at[from + e.index]);
        }
        if (r.writeConcernError) throw new MongoServerError(r.writeConcernError);
        if (errors.length && ordered) break all;
        from += docs.length;
      }
    }
    if (errors.length) {
      const failed = new Set(places);
      const end = ordered ? places[0] : Infinity;
      for (const i of Object.keys(ids)) if (failed.has(+i) || i >= end) delete ids[i];
      throw new MongoBulkWriteError(result, errors, places);
    }
    return result;
  }
  async #change(name, statement, options) {
    const c = concerned(put({ [name]: this.collectionName }, options, name === "delete" ? ["let", "comment"] : WRITE), options, this);
    return single(await this.#run(c, options, { name: name === "delete" ? "deletes" : "updates", docs: [this.#bson(statement, options)], once: once({ doc: statement }), filter: statement.q }));
  }
  async #update(q, u, multi, options) {
    const s = put({ q, u, multi, upsert: options?.upsert === true }, options, ["collation", "arrayFilters"]);
    if (options?.hint) s.hint = hint(options.hint);
    if (options?.sort) s.sort = keys(options.sort);
    const r = await this.#change("update", s, options);
    const made = r.upserted?.length ?? 0;
    return { acknowledged: true, modifiedCount: r.nModified, upsertedId: made ? r.upserted[0]._id : null, upsertedCount: made, matchedCount: r.n - made };
  }
  async updateOne(filter, update, options) {
    if (!isUpdate(update)) throw new MongoAPIError("Update document requires atomic operators");
    return this.#update(filter, update, false, options);
  }
  async updateMany(filter, update, options) {
    if (!isUpdate(update)) throw new MongoAPIError("Update document requires atomic operators");
    return this.#update(filter, update, true, options);
  }
  async replaceOne(filter, doc, options) {
    if (isUpdate(doc)) throw new MongoAPIError("Replacement document must not contain atomic operators");
    return this.#update(filter, doc, false, options);
  }
  async #delete(q, limit, options) {
    const s = put({ q, limit }, options, ["collation"]);
    if (options?.hint) s.hint = hint(options.hint);
    return { acknowledged: true, deletedCount: (await this.#change("delete", s, options)).n };
  }
  async deleteOne(filter = {}, options) { return this.#delete(filter, 1, options); }
  async deleteMany(filter = {}, options) { return this.#delete(filter, 0, options); }
  async #findAnd(query, what, options = {}) {
    const c = put({ findAndModify: this.collectionName, query, ...what }, options, ["collation", "arrayFilters", "maxTimeMS", ...WRITE]);
    if (options.projection) c.fields = options.projection;
    if (options.sort) c.sort = keys(options.sort);
    if (options.hint) c.hint = hint(options.hint);
    const r = sure(await this.#run(concerned(c, options, this), options));
    return options.includeResultMetadata ? r : r.value ?? null;
  }
  async findOneAndUpdate(filter, update, options) {
    if (!isUpdate(update)) throw new MongoAPIError("Update document requires atomic operators");
    return this.#findAnd(filter, { update, upsert: options?.upsert === true, new: options?.returnDocument === "after" }, options);
  }
  async findOneAndReplace(filter, update, options) {
    if (isUpdate(update)) throw new MongoAPIError("Replacement document must not contain atomic operators");
    return this.#findAnd(filter, { update, upsert: options?.upsert === true, new: options?.returnDocument === "after" }, options);
  }
  async findOneAndDelete(filter, options) { return this.#findAnd(filter, { remove: true }, options); }

  // ---- reading ----

  find(filter = {}, options = {}) { return new FindCursor(this.db, this, { find: this.collectionName, filter }, { ...this.options_, ...options }); }
  async findOne(filter = {}, options) {
    const c = findCommand({ find: this.collectionName, filter, limit: 1, singleBatch: true }, options);
    return (await this.#run(c, options)).cursor.firstBatch[0] ?? null;
  }
  async countDocuments(filter = {}, options = {}) {
    const pipeline = [{ $match: filter }];
    if (options.skip) pipeline.push({ $skip: options.skip });
    if (options.limit) pipeline.push({ $limit: options.limit });
    pipeline.push({ $group: { _id: 1, n: { $sum: 1 } } });
    const c = put({ aggregate: this.collectionName, pipeline, cursor: {} }, options, ["maxTimeMS", "collation", "comment", "readConcern"]);
    levelled(c);
    if (options.hint) c.hint = hint(options.hint);
    return Number((await this.#run(c, options)).cursor.firstBatch[0]?.n ?? 0);
  }
  async estimatedDocumentCount(options) { return Number((await this.#run(put({ count: this.collectionName }, options, ["maxTimeMS", "comment"]), options)).n); }
  async distinct(key, query = {}, options) { return (await this.#run(levelled(put({ distinct: this.collectionName, key, query }, options, ["maxTimeMS", "collation", "comment", "readConcern"])), options)).values; }
  aggregate(pipeline = [], options = {}) { return aggregate(this, this.collectionName, pipeline, options); }
  /** The changes in this collection, as they happen. Needs the option `transactions`. */
  watch(pipeline = [], options = {}) { return new ChangeStream(this.client, this.dbName, this.collectionName, {}, pipeline, options); }

  // ---- the collection itself ----

  async createIndex(spec, options = {}) { return (await this.createIndexes([{ key: keys(spec, 1, INDEX_WAYS), ...options }], options))[0]; }
  async createIndexes(specs, options) {
    const indexes = specs.map(({ key, name, ...o }) => {
      const k = keys(key, 1, INDEX_WAYS);
      return { ...without(o, NOT_INDEX_FIELDS), key: k, name: name ?? [...k].flat().join("_") };
    });
    sure(await this.#run(concerned(put({ createIndexes: this.collectionName, indexes }, options, ["commitQuorum", "comment", "maxTimeMS"]), options, this), options));
    return indexes.map((i) => i.name);
  }
  async dropIndex(index, options) { return sure(await this.#run(concerned({ dropIndexes: this.collectionName, index }, options, this), options)); }
  async dropIndexes(options) {
    await this.dropIndex("*", options).catch((e) => {
      if (e.code !== 26) throw e;
    });
    return true;
  }
  listIndexes(options = {}) { return new Cursor(this.db, this, { listIndexes: this.collectionName, cursor: {} }, options); }
  indexes(options) { return this.listIndexes(options).toArray(); }
  async indexExists(names, options) {
    const all = new Set((await this.indexes(options)).map((i) => i.name));
    return [names].flat().every((n) => all.has(n));
  }
  async indexInformation(options) { return Object.fromEntries((await this.indexes(options)).map((i) => [i.name, options?.full ? i : Object.entries(i.key)])); }
  async options(options) { return (await this.db.listCollections({ name: this.collectionName }, options).next())?.options ?? {}; }
  async isCapped(options) { return (await this.options(options)).capped === true; }
  async rename(to, options) {
    sure(await this.client.run("admin", concerned(put({ renameCollection: this.namespace, to: `${this.dbName}.${to}` }, options, ["dropTarget"]), options, this), options));
    return this.db.collection(to);
  }
  drop(options) { return this.db.dropCollection(this.collectionName, options); }
}

/** Does this statement change one document at most? Only then does the database know it again when it is sent twice. */
const once = ({ kind, doc }) => kind === "insert" || !(doc.multi || doc.limit === 0);
/** What was done is not confirmed as it was asked for: whoever goes on as if it were may lose it. */
const sure = (r) => {
  if (r.writeConcernError) throw new MongoServerError(r.writeConcernError);
  return r;
};
/** The error of a single statement. */
const single = (r) => {
  if (r.writeErrors) throw new MongoServerError(r.writeErrors[0]);
  return sure(r);
};
class BulkWriteResult {
  ok = 1;
  insertedCount = 0;
  matchedCount = 0;
  modifiedCount = 0;
  deletedCount = 0;
  upsertedCount = 0;
  upsertedIds = {};
  insertedIds = {};
  add(kind, r, place) {
    if (kind === "insert") this.insertedCount += r.n;
    else if (kind === "delete") this.deletedCount += r.n;
    else {
      const made = r.upserted ?? [];
      for (const u of made) this.upsertedIds[place(u.index)] = u._id;
      this.upsertedCount += made.length;
      this.matchedCount += r.n - made.length;
      this.modifiedCount += r.nModified ?? 0;
    }
  }
}
/** One operation of bulkWrite, as the command takes it. */
const statement = (operation, i, result) => {
  const name = Object.keys(operation)[0];
  const o = operation[name];
  const more = (s) => {
    put(s, o, ["collation", "arrayFilters"]);
    if (o.hint) s.hint = hint(o.hint);
    if (o.sort) s.sort = keys(o.sort);
    return s;
  };
  switch (name) {
    case "insertOne": {
      // the document itself may stand in the place of { document }
      const doc = o && typeof o === "object" && "document" in o ? o.document : o;
      if (!doc || typeof doc !== "object") throw new MongoAPIError("a document is needed");
      doc._id ??= new ObjectId();
      result.insertedIds[i] = doc._id;
      return { kind: "insert", doc };
    }
    case "updateOne":
    case "updateMany":
      if (!isUpdate(o.update)) throw new MongoAPIError("Update document requires atomic operators");
      return { kind: "update", doc: more({ q: o.filter, u: o.update, multi: name === "updateMany", upsert: o.upsert === true }) };
    case "replaceOne":
      if (isUpdate(o.replacement)) throw new MongoAPIError("Replacement document must not contain atomic operators");
      return { kind: "update", doc: more({ q: o.filter, u: o.replacement, multi: false, upsert: o.upsert === true }) };
    case "deleteOne":
    case "deleteMany":
      return { kind: "delete", doc: more({ q: o.filter, limit: name === "deleteOne" ? 1 : 0 }) };
    default:
      throw new MongoAPIError("bulkWrite only supports insertOne, updateOne, updateMany, replaceOne, deleteOne, deleteMany");
  }
};

const FIND = ["skip", "projection", "collation", "comment", "maxTimeMS", "allowDiskUse", "let", "min", "max", "returnKey", "showRecordId", "noCursorTimeout", "tailable", "awaitData", "readConcern"];
const findCommand = (c, o) => {
  if (!o) return c;
  levelled(put(c, o, FIND));
  if (o.sort && (typeof o.sort !== "object" || Object.keys(o.sort).length || o.sort.size)) c.sort = keys(o.sort);
  if (o.hint) c.hint = hint(o.hint);
  return c;
};

/** What a query finds, fetched as it is asked for. */
class Cursor {
  constructor(db, coll, command, options) {
    this.db = db;
    this.coll = coll;
    this.client = db.client;
    this.command = command;
    this.options = options;
    this.batch = options.batchSize;
    this.maps = [];
    this.reset();
  }
  reset() {
    this.docs = undefined;
    this.at = 0;
    this.id = undefined;
    this.closed = false;
  }
  get started() { return this.docs !== undefined; }
  async begin() {
    if (this.closed) return;
    try {
      this.take(sure(await this.client.run(this.db.databaseName, { ...this.command }, this.options)), "firstBatch"); // ($out and $merge write)
    } catch (e) {
      this.closed = true;
      throw e;
    }
  }
  take({ cursor }, key) {
    this.last = cursor;
    this.docs = cursor[key];
    this.at = 0;
    this.ns = cursor.ns ?? this.ns;
    // 0 comes as a number, unless longs are not promoted
    this.id = Number(cursor.id) === 0 ? undefined : cursor.id;
  }
  /** Fetches more, `size` documents where the user gave no batchSize. False: there is no more. */
  async more(extra, size) {
    if (!this.started) await this.begin();
    else if (this.id !== undefined && !this.closed) {
      const dot = this.ns.indexOf(".");
      const c = { getMore: typeof this.id === "bigint" ? this.id : Long.fromValue(this.id), collection: this.ns.slice(dot + 1), ...extra };
      // a cursor that waits for more documents stays as it is
      const batch = this.batch === undefined && !this.command.tailable && !this.command.pipeline?.[0]?.$changeStream ? size : this.batch;
      if (batch) c.batchSize = batch;
      try {
        this.take(await this.client.run(this.ns.slice(0, dot), c, this.options), "nextBatch");
      } catch (e) {
        const { id } = this;
        this.id = undefined;
        this.closed = true;
        // (the server keeps it, unless it says otherwise or is gone itself. The user hears of the error without waiting for this)
        if (id !== undefined && e?.code !== 43 && !e?.resumable) this.kill(id); // (else close() has done it meanwhile)
        throw e;
      }
    } else return false;
    return !this.closed;
  }
  value(d) { return this.maps.reduce((d, f) => f(d), d); }
  async hasNext(size) {
    while (!this.started || this.at === this.docs.length) if (!(await this.more(undefined, size))) return false;
    return true;
  }
  async next() { return (await this.hasNext()) ? this.value(this.docs[this.at++]) : null; }
  async tryNext() {
    if (!this.started || this.at === this.docs.length) await this.more();
    return this.docs && this.at < this.docs.length ? this.value(this.docs[this.at++]) : null;
  }
  async toArray() {
    let all = [], copied = false;
    // only here: between the batches of for await the program may write, and the cursor would come to that too
    while (await this.hasNext(BATCH)) {
      const some = this.at ? this.docs.slice(this.at) : this.docs;
      this.at = this.docs.length;
      if (!all.length) all = some;
      else {
        // the first batch is the cursor's own array: add to a copy of it
        if (!copied) {
          all = all.slice();
          copied = true;
        }
        // one by one: concat for each batch copies all again, and push(...some) overflows the stack
        for (const d of some) all.push(d);
      }
    }
    return this.maps.length ? all.map((d) => this.value(d)) : all;
  }
  async forEach(f) { for await (const d of this) if (f(d) === false) break; }
  async *[Symbol.asyncIterator]() {
    try {
      while (await this.hasNext()) yield this.value(this.docs[this.at++]);
    } finally {
      await this.close();
    }
  }
  map(f) {
    this.maps.push(f);
    return this;
  }
  bufferedCount() { return this.started ? this.docs.length - this.at : 0; }
  async close() {
    const id = this.id;
    this.closed = true;
    this.id = undefined;
    this.at = this.docs?.length ?? 0;
    if (id !== undefined) await this.kill(id);
  }
  /** Lets the server forget it. */
  async kill(id) {
    const dot = this.ns.indexOf(".");
    await this.client.run(this.ns.slice(0, dot), { killCursors: this.ns.slice(dot + 1), cursors: [typeof id === "bigint" ? id : Long.fromValue(id)] }, undefined, undefined, false).catch(() => {});
  }
  rewind() {
    this.close();
    this.reset();
  }
  clone() {
    // without options, so that they don't take the place of what was set on this cursor since
    const c = new this.constructor(this.db, this.coll, { ...this.command }, {});
    c.options = this.options;
    c.batch = this.batch;
    return c;
  }
  set(name, value) {
    if (this.started) throw new MongoAPIError("Cursor is already initialized");
    this.command[name] = value;
    return this;
  }
  batchSize(n) {
    if (this.started) throw new MongoAPIError("Cursor is already initialized");
    this.batch = n;
    return this;
  }
  maxTimeMS(n) { return this.set("maxTimeMS", n); }
  comment(c) { return this.set("comment", c); }
  async explain(verbosity = "allPlansExecution") { return this.client.run(this.db.databaseName, { explain: this.command, verbosity }, { session: this.options.session }); }
}
class FindCursor extends Cursor {
  constructor(db, coll, command, options) {
    super(db, coll, findCommand(command, options), options);
    if (options.limit) this.limit(options.limit);
  }
  begin() {
    if (this.batch !== undefined) this.command.batchSize = this.batch;
    return super.begin();
  }
  filter(f) { return this.set("filter", f); }
  project(p) { return this.set("projection", p); }
  sort(k, direction) { return this.set("sort", keys(k, direction)); }
  limit(n) {
    if (n < 0) this.set("singleBatch", true);
    return this.set("limit", Math.abs(n));
  }
  skip(n) { return this.set("skip", n); }
  hint(h) { return this.set("hint", hint(h)); }
  min(k) { return this.set("min", k); }
  max(k) { return this.set("max", k); }
  collation(c) { return this.set("collation", c); }
  allowDiskUse(allow = true) { return this.set("allowDiskUse", allow); }
  returnKey(yes) { return this.set("returnKey", yes); }
  showRecordId(yes) { return this.set("showRecordId", yes); }
  async count(options) { return this.coll.countDocuments(this.command.filter, options); }
}
class AggregationCursor extends Cursor {
  get pipeline() { return this.command.pipeline; }
}
for (const stage of ["match", "group", "sort", "limit", "skip", "project", "unwind", "lookup", "out", "redact", "geoNear"]) {
  AggregationCursor.prototype[stage] = function (what) {
    return this.set("pipeline", [...this.command.pipeline, { [`$${stage}`]: stage === "sort" ? keys(what) : what }]);
  };
}

/** Names of sessions that a client keeps at most. */
const IDLE = 1000;
const UNSURE = "UnknownTransactionCommitResult";
/** A commit that was made, but not confirmed as it was asked for. (79 and 100: it never can be.) */
const unsure = (e) => {
  if (!e.hasErrorLabel(UNSURE) && e.code !== 79 && e.code !== 100) e.errorLabels.push(UNSURE);
  return e;
};
/** For transactions: what is done with it either all happens, or none of it. */
class ClientSession {
  #number = 0n;
  #state = "none"; // or starting, open, committed, aborted
  #sent = false; // has the database heard of this transaction?
  #options = {};
  #sure = true; // is it known how its last transaction ended?
  constructor(client, options = {}) {
    this.client = client;
    const { id, number } = client.idle.pop() ?? { id: { id: new UUID(randomUUID()) }, number: 0n };
    this.id = id;
    this.#number = number; // a later transaction needs a higher one
    this.hasEnded = false;
    this.defaults = options.defaultTransactionOptions;
  }
  inTransaction() { return this.#state === "starting" || this.#state === "open"; }
  /** The next command begins the transaction. */
  get starts() { return this.#state === "starting"; }
  /** Marks a command as one of this session. */
  apply(client, command) {
    if (this.hasEnded) throw new MongoAPIError("Cannot use a session that has ended");
    if (client !== this.client) throw new MongoAPIError("ClientSession must be from the same MongoClient");
    command.lsid = this.id;
    if (!this.inTransaction()) return;
    command.txnNumber = this.#number;
    command.autocommit = false;
    if (this.#state === "starting") {
      command.startTransaction = true;
      if (this.#options.readConcern) levelled(Object.assign(command, { readConcern: this.#options.readConcern }));
      this.#state = "open";
      this.#sent = true;
    }
  }
  startTransaction(options) {
    if (this.inTransaction()) throw new MongoAPIError("Transaction already in progress");
    this.#number++;
    this.#state = "starting";
    this.#sent = false;
    this.#options = { ...this.defaults, ...options };
  }
  async #end(name, again) {
    const c = { [name]: 1, lsid: this.id, txnNumber: this.#number, autocommit: false };
    const w = concernOf(this.#options) ?? this.client.writeConcern;
    if (w) c.writeConcern = w;
    // (a commit that is sent again has to be that of a majority, or it could be taken for lost by the next primary)
    if (again) c.writeConcern = { wtimeout: 10_000, ...w, w: "majority" };
    this.#sure = false;
    const r = await this.client.run("admin", c);
    this.#sure = true;
    if (name === "commitTransaction" && r.writeConcernError) throw unsure(new MongoServerError({ ...r.writeConcernError, errorLabels: r.errorLabels }));
  }
  async commitTransaction() {
    const was = this.#state;
    if (was === "none") throw new MongoAPIError("No transaction started");
    if (was === "aborted") throw new MongoAPIError("Cannot call commitTransaction after calling abortTransaction");
    this.#state = "committed";
    if (this.#sent) await this.#end("commitTransaction", was === "committed");
  }
  async abortTransaction() {
    const was = this.#state;
    if (!this.inTransaction()) throw new MongoAPIError(was === "none" ? "No transaction started" : `Cannot call abortTransaction after it was ${was}`);
    this.#state = "aborted";
    if (was === "open") await this.#end("abortTransaction").catch((e) => { this.#sure = e instanceof MongoServerError; }); // it is over already
  }
  /** Runs f in a transaction, again if it came into conflict with another one. f must wait for all that it starts. */
  async withTransaction(f, options) {
    const end = Date.now() + 120_000;
    const again = (e) => e instanceof MongoError && e.hasErrorLabel("TransientTransactionError") && Date.now() < end;
    for (;;) {
      this.startTransaction(options);
      let r;
      try {
        r = await f(this);
      } catch (e) {
        if (this.inTransaction()) await this.abortTransaction();
        if (again(e)) continue;
        throw e;
      }
      if (!this.inTransaction()) return r;
      for (;;) {
        try {
          await this.commitTransaction();
          return r;
        } catch (e) {
          if (again(e)) break;
          // it may have been done: to ask again is the only way to know
          if (!(e instanceof MongoError && e.hasErrorLabel(UNSURE)) || e.code === 50 || Date.now() >= end) throw e;
          await new Promise((go) => setTimeout(go, 20));
        }
      }
    }
  }
  async endSession() {
    if (this.hasEnded) return;
    if (this.inTransaction()) await this.abortTransaction();
    this.hasEnded = true;
    await this.client.run("admin", { endSessions: [this.id] }, undefined, undefined, false).catch(() => {});
    if (this.#sure && this.client.idle.length < IDLE) this.client.idle.push({ id: this.id, number: this.#number });
  }
  async [Symbol.asyncDispose ?? Symbol.for("Symbol.asyncDispose")]() { await this.endSession(); }
}

const STAGE = ["fullDocument", "fullDocumentBeforeChange", "resumeAfter", "startAfter", "startAtOperationTime", "showExpandedEvents"];
/** Changes, as they happen: with `next`, `for await`, or as "change" events. */
class ChangeStream extends EventEmitter {
  #cursor;
  #token;
  #listening = false;
  #begin;
  closed = false;
  constructor(client, db, coll, stage, pipeline, options) {
    super();
    const c = put({ aggregate: coll, pipeline: [{ $changeStream: { ...stage, ...pick(options, STAGE) } }, ...pipeline], cursor: options.batchSize ? { batchSize: options.batchSize } : {} }, options, ["collation", "comment"]);
    this.#begin = (after) => {
      if (after) {
        const { resumeAfter, startAfter, startAtOperationTime, ...how } = c.pipeline[0].$changeStream;
        c.pipeline = [{ $changeStream: { ...how, resumeAfter: after } }, ...pipeline];
      }
      return new Cursor(client.db(db), null, { ...c }, options);
    };
    this.#cursor = this.#begin();
    this.wait = options.maxAwaitTimeMS;
    this.on("newListener", (name) => {
      if (name !== "change" || this.#listening) return;
      this.#listening = true;
      this.#listen();
    });
  }
  async #listen() {
    try {
      for await (const change of this) this.emit("change", change);
    } catch (e) {
      if (!this.closed) this.emit("error", e);
    }
  }
  /** Where a later stream can go on, given as `resumeAfter`. */
  get resumeToken() { return this.#cursor.bufferedCount() ? this.#token : this.#cursor.last?.postBatchResumeToken ?? this.#token; }
  /** Fetches changes, if there are none here. Where a lost connection or another primary ended the cursor, a new one goes on after the last change. */
  async #fetch() {
    const fetch = async () => {
      const c = this.#cursor;
      if (!c.started) await c.begin();
      if (!c.bufferedCount()) await c.more(this.wait === undefined ? {} : { maxTimeMS: this.wait });
    };
    try {
      await fetch();
    } catch (e) {
      if (this.closed) throw new MongoAPIError("ChangeStream is closed");
      if (!(e.resumable || e.errorLabels?.includes("ResumableChangeStreamError"))) throw e;
      this.#cursor = this.#begin(this.resumeToken);
      await fetch();
    }
  }
  async tryNext() {
    if (this.closed) throw new MongoAPIError("ChangeStream is closed");
    await this.#fetch();
    const c = this.#cursor;
    if (!c.bufferedCount()) return null;
    const change = c.docs[c.at++];
    this.#token = change._id;
    return change;
  }
  async next() {
    for (;;) {
      const change = await this.tryNext();
      if (change) return change;
      if (this.#cursor.id === undefined) throw new MongoAPIError("the change stream has ended");
    }
  }
  async hasNext() {
    while (!this.closed) {
      if (this.#cursor.bufferedCount()) return true;
      if (this.#cursor.started && this.#cursor.id === undefined) return false;
      await this.#fetch();
    }
    return false;
  }
  async *[Symbol.asyncIterator]() {
    try {
      while (await this.hasNext()) yield await this.tryNext();
    } catch (e) {
      if (!this.closed) throw e;
    } finally {
      await this.close();
    }
  }
  async close() {
    if (this.closed) return;
    this.closed = true;
    await this.#cursor.close();
    this.emit("close");
  }
}

return { BaseClient, Db, Collection, FindCursor, AggregationCursor, ClientSession, ChangeStream, BulkWriteResult, MongoError, MongoAPIError, MongoServerError, MongoBulkWriteError };
};
