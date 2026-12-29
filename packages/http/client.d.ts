export interface ClientOptions extends FormatOptions {
  /** Sent with each request, for example the two of a service token of Cloudflare Access. */
  headers?: Record<string, string>;
  /** Used in the place of the global `fetch`: a binding of Workers VPC, as `(url, init) => env.DB.fetch(url, init)`. */
  fetch?: (url: string, init: RequestInit) => Promise<Response>;
  /** How often a command is sent once more after the connection failed or the server was busy. 2 unless you say otherwise. */
  retries?: number;
  /** How many requests this client has on their way at a time, the others wait. 32 unless you say otherwise, as for a key. */
  atOnce?: number;
  /** How long one request may take, in milliseconds. 125,000 unless you say otherwise. */
  timeoutMS?: number;
  /** Lets the key go over `http://` to another machine, readable for everyone on the way. */
  insecure?: boolean;
  writeConcern?: WriteConcern;
  w?: number | "majority";
  j?: boolean;
  journal?: boolean;
}
/** No answer came. If this was a write, it may have been done all the same: `uncertain` says so. */
export class NetworkError extends MongoError {
  uncertain: boolean;
  /** The status of an answer that wasn't the database's. */
  status?: number;
}
/** A database at an address. It holds no connection, so it costs nothing to make one for each request. */
export class Client {
  constructor(url: string, key: string, options?: ClientOptions);
  readonly url: string;
  readonly options: ClientOptions;
  db(name?: string, options?: { writeConcern?: WriteConcern }): Db;
  startSession(options?: { defaultTransactionOptions?: TransactionOptions }): ClientSession;
  withSession<R>(f: (session: ClientSession) => Promise<R>): Promise<R>;
  withSession<R>(options: { defaultTransactionOptions?: TransactionOptions }, f: (session: ClientSession) => Promise<R>): Promise<R>;
  /**
   * Sends several operations in one request. The function starts them with the client it gets, and gives back a list of them without
   * waiting: `client.batch((c) => [c.db("shop").collection("orders").insertOne({}), ...])`. They run one after another, up to the first that fails.
   * `ordered: false`: the others run too, and each operation's own promise says what became of it.
   * `transaction`: all is done, or nothing. The server has to be a replica set for that.
   */
  batch<T extends readonly unknown[]>(f: (client: Client) => readonly [...T], options?: { transaction?: boolean; ordered?: boolean; signal?: AbortSignal }): Promise<{ -readonly [K in keyof T]: Awaited<T[K]> }>;
  /** Does nothing. It is here for code that closes other clients. */
  close(): Promise<void>;
  [Symbol.asyncDispose](): Promise<void>;
}
/** A client for the database at this address, such as "https://db.example.com", with a key from the dashboard. */
export function connect(url: string, key: string, options?: ClientOptions): Client;
