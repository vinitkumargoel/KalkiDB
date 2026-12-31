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
