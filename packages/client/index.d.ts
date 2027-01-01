// Made from client.d.ts and packages/node/index.d.ts by build.js: change those.
// The types follow those of MongoDB's driver, with the parts that this package has.
import { EventEmitter } from "node:events";
import * as BSON from "bson";
export { Binary, Decimal128, Double, Int32, Long, MaxKey, MinKey, ObjectId, Timestamp, UUID } from "bson";
export { BSON };

export type Document = BSON.Document;
export type WithId<T> = Omit<T, "_id"> & { _id: T extends { _id: infer I } ? I : BSON.ObjectId };
export type OptionalId<T> = Omit<T, "_id"> & { _id?: T extends { _id?: infer I } ? I : unknown };
/** A condition for each field, with paths such as "address.city", and operators. */
export type Filter<T> = { [K in keyof WithId<T>]?: Condition<WithId<T>[K]> } & { $and?: Filter<T>[]; $or?: Filter<T>[]; $nor?: Filter<T>[]; $expr?: unknown; $where?: unknown; $text?: unknown; $comment?: unknown; $jsonSchema?: Document } & Record<string, any>;
export type Condition<V> = V | (V extends readonly (infer E)[] ? E : never) | (V extends string ? RegExp : never) | { [operator: `$${string}`]: any } | null;
export type UpdateFilter<T> = { $set?: Partial<T> & Document; $unset?: { [K in keyof T]?: unknown } & Document; $inc?: Document; $push?: Document; $pull?: Document; $setOnInsert?: Partial<T> & Document } & { [operator: `$${string}`]: Document };
export type SortDirection = 1 | -1 | "asc" | "desc" | "ascending" | "descending" | { $meta: string };
export type Sort = string | [string, SortDirection] | [string, SortDirection][] | string[] | { [field: string]: SortDirection } | Map<string, SortDirection>;
export type IndexDirection = 1 | -1 | "2d" | "2dsphere" | "text" | "hashed" | number;
export type IndexSpecification = string | string[] | [string, IndexDirection][] | { [field: string]: IndexDirection } | Map<string, IndexDirection>;
export type Hint = string | { [field: string]: IndexDirection };

export interface WriteConcern { w?: number | "majority"; j?: boolean; wtimeout?: number; wtimeoutMS?: number }
export interface ReadConcern { level?: "local" | "available" | "majority" | "linearizable" | "snapshot"; atClusterTime?: BSON.Timestamp; afterClusterTime?: BSON.Timestamp }
/** How documents are turned into BSON and back. */
export interface FormatOptions {
  ignoreUndefined?: boolean;
  serializeFunctions?: boolean;
  checkKeys?: boolean;
  promoteLongs?: boolean;
  promoteValues?: boolean;
  promoteBuffers?: boolean;
  useBigInt64?: boolean;
  bsonRegExp?: boolean;
  raw?: boolean;
}
export interface CommandOptions extends FormatOptions {
  session?: ClientSession;
  /** Ends the wait for the answer. The server may still do what it was asked. */
  signal?: AbortSignal;
}
export interface WriteOptions extends CommandOptions {
  writeConcern?: WriteConcern;
  /** `{ j: true }` waits until the write is on disk. */
  w?: number | "majority";
  j?: boolean;
  journal?: boolean;
  comment?: unknown;
  bypassDocumentValidation?: boolean;
  let?: Document;
}
export interface UpdateOptions extends WriteOptions { upsert?: boolean; arrayFilters?: Document[]; collation?: Document; hint?: Hint; sort?: Sort }
export interface DeleteOptions extends WriteOptions { collation?: Document; hint?: Hint }
export interface ReadOptions extends CommandOptions { collation?: Document; comment?: unknown; maxTimeMS?: number; readConcern?: ReadConcern | string; hint?: Hint }
export interface FindOptions extends ReadOptions {
  projection?: Document;
  sort?: Sort;
  skip?: number;
  limit?: number;
  batchSize?: number;
  allowDiskUse?: boolean;
  let?: Document;
  min?: Document;
  max?: Document;
  returnKey?: boolean;
  showRecordId?: boolean;
  noCursorTimeout?: boolean;
  tailable?: boolean;
  awaitData?: boolean;
}
export interface AggregateOptions extends ReadOptions { batchSize?: number; allowDiskUse?: boolean; let?: Document; bypassDocumentValidation?: boolean; out?: string; writeConcern?: WriteConcern }
export interface FindOneAndUpdateOptions extends UpdateOptions { projection?: Document; returnDocument?: "before" | "after"; includeResultMetadata?: boolean; maxTimeMS?: number }
export interface BulkWriteOptions extends WriteOptions { ordered?: boolean }
export interface ChangeStreamOptions extends CommandOptions {
  fullDocument?: "default" | "updateLookup" | "whenAvailable" | "required";
  fullDocumentBeforeChange?: "off" | "whenAvailable" | "required";
  resumeAfter?: unknown;
  startAfter?: unknown;
  startAtOperationTime?: BSON.Timestamp;
  showExpandedEvents?: boolean;
  batchSize?: number;
  collation?: Document;
  comment?: unknown;
  /** How long `tryNext` waits for a change. */
  maxAwaitTimeMS?: number;
}
export interface TransactionOptions { readConcern?: ReadConcern | string; writeConcern?: WriteConcern }
export interface IndexOptions extends WriteOptions {
  name?: string;
  unique?: boolean;
  sparse?: boolean;
  hidden?: boolean;
  expireAfterSeconds?: number;
  partialFilterExpression?: Document;
  collation?: Document;
  [option: string]: unknown;
}

export interface InsertOneResult<T = Document> { acknowledged: boolean; insertedId: WithId<T>["_id"] }
export interface InsertManyResult<T = Document> { acknowledged: boolean; insertedCount: number; insertedIds: { [index: number]: WithId<T>["_id"] } }
export interface UpdateResult { acknowledged: boolean; matchedCount: number; modifiedCount: number; upsertedCount: number; upsertedId: any }
export interface DeleteResult { acknowledged: boolean; deletedCount: number }
export interface BulkWriteResult {
  ok: number;
  insertedCount: number;
  matchedCount: number;
  modifiedCount: number;
  deletedCount: number;
  upsertedCount: number;
  upsertedIds: { [index: number]: any };
  insertedIds: { [index: number]: any };
}
type Several = { collation?: Document; hint?: Hint };
export type AnyBulkWriteOperation<T = Document> =
  | { insertOne: { document: OptionalId<T> } }
  | { updateOne: { filter: Filter<T>; update: UpdateFilter<T> | Document[]; upsert?: boolean; arrayFilters?: Document[]; sort?: Sort } & Several }
  | { updateMany: { filter: Filter<T>; update: UpdateFilter<T> | Document[]; upsert?: boolean; arrayFilters?: Document[] } & Several }
  | { replaceOne: { filter: Filter<T>; replacement: Omit<T, "_id"> & { _id?: any }; upsert?: boolean; sort?: Sort } & Several }
  | { deleteOne: { filter: Filter<T> } & Several }
  | { deleteMany: { filter: Filter<T> } & Several };

export class MongoError extends Error {
  code?: number;
  codeName?: string;
  errorLabels: string[];
  hasErrorLabel(label: string): boolean;
}
/** Wrong use, found before anything ran. */
export class MongoAPIError extends MongoError {}
/** A command that the database refused or could not carry out. */
export class MongoServerError extends MongoError {
  errorResponse: Document;
  keyPattern?: Document;
  keyValue?: Document;
  errInfo?: Document;
}
/** Some statements failed: `result` says what was done, `writeErrors` what was not. */
export class MongoBulkWriteError extends MongoServerError {
  result: BulkWriteResult;
  writeErrors: { index: number; code: number; errmsg: string; err: Document }[];
  get insertedCount(): number;
  get matchedCount(): number;
  get modifiedCount(): number;
  get deletedCount(): number;
  get upsertedCount(): number;
  get insertedIds(): { [index: number]: any };
  get upsertedIds(): { [index: number]: any };
}

export interface MongoClientOptions extends FormatOptions {
  auth?: { username: string; password: string };
  authSource?: string;
  /** The best that the user has, unless you say otherwise. */
  authMechanism?: "DEFAULT" | "SCRAM-SHA-1" | "SCRAM-SHA-256";
  replicaSet?: string;
  /** Stay with the server in the address, also if it isn't the primary. */
  directConnection?: boolean;
  appName?: string;
  readPreference?: "primary" | "primaryPreferred";
  tls?: boolean;
  tlsCAFile?: string;
  tlsCertificateKeyFile?: string;
  tlsCertificateKeyFilePassword?: string;
  tlsAllowInvalidCertificates?: boolean;
  tlsAllowInvalidHostnames?: boolean;
  tlsInsecure?: boolean;
  /** Certificates and keys themselves, as Node.js takes them. */
  ca?: string | Buffer | (string | Buffer)[];
  cert?: string | Buffer;
  key?: string | Buffer;
  passphrase?: string;
  servername?: string;
  rejectUnauthorized?: boolean;
  checkServerIdentity?: (host: string, certificate: any) => Error | undefined;
  secureContext?: unknown;
  ciphers?: string;
  minVersion?: string;
  maxVersion?: string;
  /** How long finding a server that takes commands may take, in milliseconds. 30,000 unless you say otherwise. */
  serverSelectionTimeoutMS?: number;
  /** 30,000 unless you say otherwise. */
  connectTimeoutMS?: number;
  /** After so long without an answer a connection is given up. Never unless you say otherwise. */
  socketTimeoutMS?: number;
  /** How often it looks whether a server that owes an answer is still there. 10,000 unless you say otherwise. */
  heartbeatFrequencyMS?: number;
  /** Connections for commands that need one of their own. 100 unless you say otherwise. */
  maxPoolSize?: number;
  /** How long a command may wait for one of them. For ever unless you say otherwise. */
  waitQueueTimeoutMS?: number;
  /** Connections that quick commands share. 2 unless you say otherwise. */
  sharedConnections?: number;
  retryReads?: boolean;
  retryWrites?: boolean;
  writeConcern?: WriteConcern;
  w?: number | "majority";
  j?: boolean;
  journal?: boolean;
  wtimeoutMS?: number;
  // these change nothing here
  minPoolSize?: number;
  maxIdleTimeMS?: number;
  maxConnecting?: number;
  compressors?: unknown;
  zlibCompressionLevel?: number;
  localThresholdMS?: number;
  monitorCommands?: boolean;
  driverInfo?: unknown;
  serverMonitoringMode?: string;
}
/** No answer came. If this was a write, it may have been done all the same: `uncertain` says so. */
export class MongoNetworkError extends MongoError {
  uncertain: boolean;
}
/** No server could be reached that takes commands. */
export class MongoServerSelectionError extends MongoNetworkError {}
/** All connections of `maxPoolSize` were busy for `waitQueueTimeoutMS`. */
export class MongoWaitQueueTimeoutError extends MongoError {}
/** A server, a replica set or a router, over connections that stay. Make one for the whole program. */
export class MongoClient extends EventEmitter {
  constructor(url: string, options?: MongoClientOptions);
  static connect(url: string, options?: MongoClientOptions): Promise<MongoClient>;
  readonly options: MongoClientOptions;
  connect(): Promise<this>;
  /** Is there a server that takes commands right now? */
  readonly connected: boolean;
  /** The database with this name, or the one that the address names. */
  db(name?: string, options?: { writeConcern?: WriteConcern }): Db;
  startSession(options?: { defaultTransactionOptions?: TransactionOptions }): ClientSession;
  withSession<R>(f: (session: ClientSession) => Promise<R>): Promise<R>;
  withSession<R>(options: { defaultTransactionOptions?: TransactionOptions }, f: (session: ClientSession) => Promise<R>): Promise<R>;
  /** The changes in all databases. Needs a replica set, if only of one member. */
  watch<C = Document>(pipeline?: Document[], options?: ChangeStreamOptions): ChangeStream<C>;
  close(): Promise<void>;
  [Symbol.asyncDispose](): Promise<void>;
}

export class Db {
  readonly databaseName: string;
  readonly namespace: string;
  readonly client: MongoClient;
  collection<T extends Document = Document>(name: string, options?: WriteOptions): Collection<T>;
  /** Runs any command. */
  command(command: Document, options?: CommandOptions): Promise<Document>;
  admin(): {
    command(command: Document, options?: CommandOptions): Promise<Document>;
    ping(): Promise<Document>;
    serverStatus(): Promise<Document>;
    buildInfo(): Promise<Document>;
    listDatabases(options?: { filter?: Document; nameOnly?: boolean }): Promise<{ databases: { name: string; sizeOnDisk?: number; empty?: boolean }[]; totalSize?: number; ok: number }>;
    validateCollection(name: string, options?: Document): Promise<Document>;
  };
  stats(options?: CommandOptions & { scale?: number }): Promise<Document>;
  createCollection<T extends Document = Document>(name: string, options?: WriteOptions & Document): Promise<Collection<T>>;
  listCollections(filter?: Document, options?: CommandOptions & { nameOnly?: boolean; batchSize?: number }): Cursor<{ name: string; type?: string; options?: Document; info?: Document; idIndex?: Document }>;
  collections(options?: CommandOptions): Promise<Collection[]>;
  dropCollection(name: string, options?: WriteOptions): Promise<boolean>;
  dropDatabase(options?: WriteOptions): Promise<boolean>;
  renameCollection(from: string, to: string, options?: WriteOptions & { dropTarget?: boolean }): Promise<Collection>;
  createIndex(collection: string, spec: IndexSpecification, options?: IndexOptions): Promise<string>;
  aggregate<R extends Document = Document>(pipeline?: Document[], options?: AggregateOptions): AggregationCursor<R>;
  watch<C = Document>(pipeline?: Document[], options?: ChangeStreamOptions): ChangeStream<C>;
}

export class Collection<T extends Document = Document> {
  readonly db: Db;
  readonly dbName: string;
  readonly collectionName: string;
  readonly namespace: string;
  insertOne(doc: OptionalId<T>, options?: WriteOptions): Promise<InsertOneResult<T>>;
  insertMany(docs: readonly OptionalId<T>[], options?: BulkWriteOptions): Promise<InsertManyResult<T>>;
  bulkWrite(operations: readonly AnyBulkWriteOperation<T>[], options?: BulkWriteOptions): Promise<BulkWriteResult>;
  updateOne(filter: Filter<T>, update: UpdateFilter<T> | Document[], options?: UpdateOptions): Promise<UpdateResult>;
  updateMany(filter: Filter<T>, update: UpdateFilter<T> | Document[], options?: UpdateOptions): Promise<UpdateResult>;
  replaceOne(filter: Filter<T>, doc: Omit<T, "_id"> & { _id?: any }, options?: UpdateOptions): Promise<UpdateResult>;
  deleteOne(filter?: Filter<T>, options?: DeleteOptions): Promise<DeleteResult>;
  deleteMany(filter?: Filter<T>, options?: DeleteOptions): Promise<DeleteResult>;
  findOneAndUpdate(filter: Filter<T>, update: UpdateFilter<T> | Document[], options: FindOneAndUpdateOptions & { includeResultMetadata: true }): Promise<Document>;
  findOneAndUpdate(filter: Filter<T>, update: UpdateFilter<T> | Document[], options?: FindOneAndUpdateOptions): Promise<WithId<T> | null>;
  findOneAndReplace(filter: Filter<T>, doc: Omit<T, "_id"> & { _id?: any }, options: FindOneAndUpdateOptions & { includeResultMetadata: true }): Promise<Document>;
  findOneAndReplace(filter: Filter<T>, doc: Omit<T, "_id"> & { _id?: any }, options?: FindOneAndUpdateOptions): Promise<WithId<T> | null>;
  findOneAndDelete(filter: Filter<T>, options: FindOneAndUpdateOptions & { includeResultMetadata: true }): Promise<Document>;
  findOneAndDelete(filter: Filter<T>, options?: FindOneAndUpdateOptions): Promise<WithId<T> | null>;
  find<R = WithId<T>>(filter?: Filter<T>, options?: FindOptions): FindCursor<R>;
  findOne<R = WithId<T>>(filter?: Filter<T>, options?: FindOptions): Promise<R | null>;
  countDocuments(filter?: Filter<T>, options?: ReadOptions & { skip?: number; limit?: number }): Promise<number>;
  estimatedDocumentCount(options?: ReadOptions): Promise<number>;
  distinct<V = any>(key: string, filter?: Filter<T>, options?: ReadOptions): Promise<V[]>;
  aggregate<R extends Document = Document>(pipeline?: Document[], options?: AggregateOptions): AggregationCursor<R>;
  /** The changes in this collection, as they happen. Needs a replica set, if only of one member. */
  watch<C = Document>(pipeline?: Document[], options?: ChangeStreamOptions): ChangeStream<C>;
  createIndex(spec: IndexSpecification, options?: IndexOptions): Promise<string>;
  createIndexes(specs: ({ key: IndexSpecification } & Document)[], options?: WriteOptions): Promise<string[]>;
  dropIndex(index: string | Document, options?: WriteOptions): Promise<Document>;
  dropIndexes(options?: WriteOptions): Promise<boolean>;
  listIndexes(options?: CommandOptions & { batchSize?: number }): Cursor<Document>;
  indexes(options?: CommandOptions): Promise<Document[]>;
  indexExists(names: string | string[], options?: CommandOptions): Promise<boolean>;
  indexInformation(options?: CommandOptions & { full?: boolean }): Promise<Document>;
  options(options?: CommandOptions): Promise<Document>;
  isCapped(options?: CommandOptions): Promise<boolean>;
  rename(to: string, options?: WriteOptions & { dropTarget?: boolean }): Promise<Collection>;
  drop(options?: WriteOptions): Promise<boolean>;
}

/** What a query finds, fetched as it is asked for. */
export class Cursor<T = Document> implements AsyncIterable<T> {
  readonly closed: boolean;
  hasNext(): Promise<boolean>;
  next(): Promise<T | null>;
  tryNext(): Promise<T | null>;
  toArray(): Promise<T[]>;
  forEach(f: (doc: T) => boolean | void): Promise<void>;
  map<R>(f: (doc: T) => R): Cursor<R>;
  bufferedCount(): number;
  batchSize(n: number): this;
  maxTimeMS(n: number): this;
  comment(comment: unknown): this;
  explain(verbosity?: "queryPlanner" | "executionStats" | "allPlansExecution"): Promise<Document>;
  rewind(): void;
  clone(): this;
  close(): Promise<void>;
  [Symbol.asyncIterator](): AsyncGenerator<T, void, void>;
}
export class FindCursor<T = Document> extends Cursor<T> {
  filter(filter: Document): this;
  project<R = Document>(projection: Document): FindCursor<R>;
  sort(sort: Sort, direction?: SortDirection): this;
  limit(n: number): this;
  skip(n: number): this;
  hint(hint: Hint): this;
  min(key: Document): this;
  max(key: Document): this;
  collation(collation: Document): this;
  allowDiskUse(allow?: boolean): this;
  returnKey(yes: boolean): this;
  showRecordId(yes: boolean): this;
  count(options?: ReadOptions): Promise<number>;
}
export class AggregationCursor<T = Document> extends Cursor<T> {
  readonly pipeline: Document[];
  match(what: Document): this;
  group(what: Document): this;
  sort(what: Sort): this;
  limit(what: number): this;
  skip(what: number): this;
  project(what: Document): this;
  unwind(what: string | Document): this;
  lookup(what: Document): this;
  out(what: string | Document): this;
  redact(what: Document): this;
  geoNear(what: Document): this;
}

/** For transactions: what is done with it either all happens, or none of it. */
export class ClientSession {
  readonly id: Document;
  readonly hasEnded: boolean;
  inTransaction(): boolean;
  startTransaction(options?: TransactionOptions): void;
  commitTransaction(): Promise<void>;
  abortTransaction(): Promise<void>;
  /** Runs f in a transaction, again if it came into conflict with another one. f must wait for all that it starts. */
  withTransaction<R>(f: (session: ClientSession) => Promise<R>, options?: TransactionOptions): Promise<R>;
  endSession(): Promise<void>;
  [Symbol.asyncDispose](): Promise<void>;
}

/** Changes, as they happen: with `next`, `for await`, or as "change" events. */
export class ChangeStream<C = Document> extends EventEmitter implements AsyncIterable<C> {
  readonly closed: boolean;
  /** Where a later stream can go on, given as `resumeAfter`. */
  readonly resumeToken: unknown;
  hasNext(): Promise<boolean>;
  next(): Promise<C>;
  tryNext(): Promise<C | null>;
  close(): Promise<void>;
  [Symbol.asyncIterator](): AsyncGenerator<C, void, void>;
}
