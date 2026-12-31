// What the shell knows beyond the language: databases, collections, cursors and the helpers for sets and clusters, named and
// behaving as in mongosh. Names with two underscores are functions of src/terminal/shell/script.rs. Every call waits for its answer.
(() => {
const G = globalThis, has = (o, k) => Object.hasOwn(o, k);
const isDoc = x => x !== null && typeof x == 'object' && !Array.isArray(x);
const num = x => x === undefined || x === null ? 0 : typeof x == 'number' ? x : Number(x.toString().replace(/[^-\d.]/g, ''));
const put = (o, more) => { for (const k of Object.keys(more || {})) if (more[k] !== undefined) o[k] = more[k]; return o };
const pick = (o, names) => { const r = {}; for (const k of names) if (o && o[k] !== undefined) r[k] = o[k]; return r };
const need = (x, what) => { if (x === undefined || x === null) throw new MongoshInvalidInputError(`Missing required argument: ${what}`); return x };
const needDoc = (x, what) => { if (!isDoc(x)) throw new MongoshInvalidInputError(`${what} has to be an object`); return x };
const hidden = (o, more) => { for (const k of Object.keys(more)) Object.defineProperty(o, k, { value: more[k], writable: true, configurable: true }); return o };

// ---- errors ----

const errorClass = name => { const C = class extends Error { constructor(m) { super(m); hidden(this, { name }) } }; Object.defineProperty(C, 'name', { value: name }); return C };
const MongoError = errorClass('MongoError'), MongoNetworkError = errorClass('MongoNetworkError'), MongoshInvalidInputError = errorClass('MongoshInvalidInputError'), MongoInvalidArgumentError = errorClass('MongoInvalidArgumentError');
class MongoServerError extends Error {
  constructor(r) {
    super(r.errmsg);
    hidden(this, { name: 'MongoServerError' });
    for (const k of Object.keys(r)) if (k != 'errmsg') this[k] = r[k];
    hidden(this, { errorResponse: r, errmsg: r.errmsg });
  }
}
class MongoWriteConcernError extends MongoServerError {
  constructor(r, result) { super(r); hidden(this, { name: 'MongoWriteConcernError' }); this.result = result }
}
class MongoBulkWriteError extends Error {
  constructor(errors, result) {
    super(errors[0].errmsg);
    hidden(this, { name: 'MongoBulkWriteError' });
    this.code = errors[0].code; this.writeErrors = errors; this.result = result;
  }
}
Object.assign(G, { MongoInvalidArgumentError, MongoError, MongoNetworkError, MongoServerError, MongoBulkWriteError, MongoWriteConcernError });

// ---- connections ----

const writes = new Set(['insert', 'update', 'delete', 'findAndModify', 'create', 'createIndexes', 'drop', 'dropDatabase', 'dropIndexes', 'collMod', 'renameCollection', 'convertToCapped',
  'createUser', 'updateUser', 'dropUser', 'createRole', 'updateRole', 'dropRole', 'grantRolesToUser', 'revokeRolesFromUser']);
const reads = new Set(['find', 'aggregate', 'count', 'distinct']);
class Mongo {
  constructor(uri, n) {
    hidden(this, { _n: n ?? __connect(need(uri, 'an address')), _s: null, _read: null, _level: null, _concern: null });
    const i = __info(this._n);
    this._level = i.level ?? null; this._concern = i.concern ?? null;
  }
  /** Sends a command and gives back the answer, whatever it says. */
  _send(db, cmd, s) {
    cmd = put({}, cmd);
    const name = Object.keys(cmd)[0], out = name == 'aggregate' && (cmd.pipeline || []).some(x => x.$out || x.$merge);
    if (this._concern && !cmd.writeConcern && (writes.has(name) || out) && !(s && s._on)) cmd.writeConcern = this._concern;
    if (this._level && !cmd.readConcern && reads.has(name) && !(s && s._on)) cmd.readConcern = { level: this._level };
    if (this._read && !cmd.$readPreference && !writes.has(name)) cmd.$readPreference = this._read;
    if (s) s._mark(cmd);
    return __run(this._n, db, cmd);
  }
  _run(db, cmd, s) {
    const r = this._send(db, cmd, s);
    if (!num(r.ok)) throw new MongoServerError(r);
    return r;
  }
  getDB(name) { return new Database(this, need(name, 'the name of a database')) }
  getDBs(o) { return this._run('admin', put({ listDatabases: 1 }, o)) }
  getDBNames(o) { return this.getDBs(put({ nameOnly: true }, o)).databases.map(d => d.name) }
  adminCommand(c) { return this._run('admin', command(c)) }
  getURI() { return __info(this._n).uri }
  setReadPref(mode, tagSet) { this._read = put({ mode }, { tagSet: tagSet && tagSet.length ? tagSet : undefined }) }
  getReadPref() { return this._read || { mode: 'primary' } }
  getReadPrefMode() { return this.getReadPref().mode }
  setReadConcern(level) { this._level = level }
  getReadConcern() { return this._level ?? undefined }
  setWriteConcern(w, wtimeout, j) { this._concern = isDoc(w) ? w : put({ w }, { wtimeout, j }) }
  getWriteConcern() { return this._concern ?? undefined }
  startSession(o) { return new Session(this, o || {}) }
  watch(pipeline, o) { return new Database(this, 'admin')._watch(pipeline, put({ allChangesForCluster: true }, o)) }
  setSecondaryOk() { this.setReadPref('primaryPreferred') }
  getLogComponents() { return this.adminCommand({ getParameter: 1, logComponentVerbosity: 1 }).logComponentVerbosity }
  connect() {}
  close() { __close(this._n) }
  toString() { return this.getURI() }
}
const command = c => typeof c == 'string' ? { [c]: 1 } : needDoc(c, 'a command');

class Session {
  constructor(mongo, o) {
    const r = mongo._run('admin', { startSession: 1 });
    this.id = r.id;
    hidden(this, { _m: mongo, _o: o, _on: false, _first: false, _sent: false, _n: 0, _t: {}, _over: false });
  }
  _mark(cmd) {
    if (this._over) throw new MongoError('Cannot use a session that has ended');
    cmd.lsid = this.id;
    if (!this._on) return;
    cmd.txnNumber = NumberLong(this._n); cmd.autocommit = false;
    if (this._first) { cmd.startTransaction = true; put(cmd, pick(this._t, ['readConcern'])); this._first = false }
    this._sent = true;
  }
  getDatabase(name) { const d = new Database(this._m, name); d._s = this; return d }
  startTransaction(o) {
    if (this._on) throw new MongoError('Transaction already in progress');
    this._n++; this._t = put(put({}, this._o.defaultTransactionOptions), o); this._on = this._first = true; this._sent = false;
  }
  _end(name) {
    if (!this._on) throw new MongoError('No transaction started');
    try {
      if (this._sent) this._m._run('admin', put({ [name]: 1 }, pick(this._t, ['writeConcern'])), this);
    } finally { this._on = false }
  }
  commitTransaction() { this._end('commitTransaction') }
  abortTransaction() { this._end('abortTransaction') }
  withTransaction(f, o) {
    const end = Date.now() + 120000, again = e => (e.errorLabels || []).includes('TransientTransactionError') && Date.now() < end;
    for (;;) {
      this.startTransaction(o);
      let r;
      try { r = __await(f(this)) } catch (e) {
        if (this._on) try { this.abortTransaction() } catch {}
        if (again(e)) continue;
        throw e;
      }
      if (!this._on) return r;
      try { this.commitTransaction(); return r } catch (e) { if (!again(e)) throw e }
    }
  }
  getOptions() { return this._o }
  hasEnded() { return this._over }
  endSession() {
    if (this._over) return;
    if (this._on) try { this.abortTransaction() } catch {}
    this._m._send('admin', { endSessions: [this.id] });
    this._over = true;
  }
}

// ---- cursors ----

class Cursor {
  constructor(c) { hidden(this, { _c: c, _buf: [], _at: 0, _id: null, _ns: null, _map: [], _closed: false, _batch: undefined }) }
  _db() { return this._c._db }
  _take(r) { this._id = num(r.cursor.id) ? r.cursor.id : 0; this._ns = r.cursor.ns; this._buf = r.cursor.firstBatch || r.cursor.nextBatch; this._at = 0 }
  _open() { if (this._id === null) this._take(this._db()._run(this._command())) }
  _more() {
    const cut = this._ns.indexOf('.');
    this._take(this._db()._m._run(this._ns.slice(0, cut), put({ getMore: this._id, collection: this._ns.slice(cut + 1) }, { batchSize: this._batch, maxTimeMS: this._wait }), this._db()._s));
  }
  _fresh() { if (this._id !== null) throw new MongoError('Cursor is already initialized') }
  /** Is there a document at hand, after asking the server at most once? */
  _look() {
    if (this._closed) return false;
    this._open();
    if (this._at >= this._buf.length && this._id) this._more();
    return this._at < this._buf.length;
  }
  hasNext() { while (!this._look()) if (this._closed || !this._id) return false; return true }
  _one() { let d = this._buf[this._at]; this._buf[this._at++] = undefined; for (const f of this._map) d = f(d); return d }
  next() { return this.hasNext() ? this._one() : null }
  tryNext() { return this._look() ? this._one() : null }
  toArray() { const r = []; while (this.hasNext()) r.push(this._one()); return r }
  forEach(f) { while (this.hasNext()) if (__await(f(this._one())) === false) break }
  map(f) { this._map.push(f); return this }
  itcount() { let n = 0; while (this.hasNext()) { this._one(); n++ } return n }
  objsLeftInBatch() { return this._buf.length - this._at }
  isClosed() { return this._closed || this._id === 0 && this._at >= this._buf.length }
  isExhausted() { return this.isClosed() && !this.objsLeftInBatch() }
  batchSize(n) { this._batch = n; if (this._id === null) this._size(n); return this }
  pretty() { return this }
  close() {
    if (this._id && !this._closed) { const cut = this._ns.indexOf('.'); this._db()._m._send(this._ns.slice(0, cut), { killCursors: this._ns.slice(cut + 1), cursors: [this._id] }, this._db()._s) }
    this._closed = true; this._buf = [];
  }
  *[Symbol.iterator]() { try { while (this.hasNext()) yield this._one() } finally { this.close() } }
  _page() {
    const n = config.get('displayBatchSize'), r = [];
    while (r.length < n && this.hasNext()) r.push(this._one());
    return { list: r, more: r.length == n && this.hasNext() };
  }
}
class FindCursor extends Cursor {
  constructor(c, cmd) { super(c); hidden(this, { _cmd: cmd, _wait: undefined }) }
  _command() {
    const c = put({}, this._cmd);
    if (c.limit < 0) { c.limit = -c.limit; c.singleBatch = true }
    if (!c.limit) delete c.limit;
    return c;
  }
  _set(k, v) { this._fresh(); this._cmd[k] = v; return this }
  _size(n) { this._cmd.batchSize = n }
  sort(s) { return this._set('sort', s) }
  limit(n) { return this._set('limit', n) }
  skip(n) { return this._set('skip', n) }
  projection(p) { return this._set('projection', p) }
  hint(h) { return this._set('hint', h) }
  comment(c) { return this._set('comment', c) }
  collation(c) { return this._set('collation', c) }
  maxTimeMS(n) { return this._set('maxTimeMS', n) }
  maxAwaitTimeMS(n) { this._wait = n; return this }
  min(d) { return this._set('min', d) }
  max(d) { return this._set('max', d) }
  let(d) { return this._set('let', d) }
  returnKey(b = true) { return this._set('returnKey', b) }
  showRecordId() { return this._set('showRecordId', true) }
  noCursorTimeout() { return this._set('noCursorTimeout', true) }
  allowPartialResults() { return this._set('allowPartialResults', true) }
  allowDiskUse(b = true) { return this._set('allowDiskUse', b) }
  tailable(o) { this._set('tailable', true); return o && o.awaitData ? this._set('awaitData', true) : this }
  readConcern(level) { return this._set('readConcern', { level }) }
  readPref(mode, tagSet) { return this._set('$readPreference', put({ mode }, { tagSet })) }
  addOption(n) { for (const [bit, k] of [[2, 'tailable'], [16, 'noCursorTimeout'], [32, 'awaitData'], [128, 'allowPartialResults']]) if (n & bit) this._set(k, true); return this }
  count() { return num(this._db()._run(put({ count: this._cmd.find, query: this._cmd.filter }, pick(this._cmd, ['hint', 'collation', 'maxTimeMS', 'readConcern']))).n) }
  size() { return num(this._db()._run(put({ count: this._cmd.find, query: this._cmd.filter }, pick(this._command(), ['hint', 'collation', 'maxTimeMS', 'readConcern', 'skip', 'limit']))).n) }
  explain(v) { return explain(this._db(), this._command(), v) }
}
class AggregationCursor extends Cursor {
  constructor(c, cmd) { super(c); hidden(this, { _cmd: cmd, _wait: undefined }) }
  _command() { return this._cmd }
  _size(n) { this._cmd.cursor = put({}, { batchSize: n }) }
  maxTimeMS(n) { this._fresh(); this._cmd.maxTimeMS = n; return this }
  explain(v) { const c = put({}, this._cmd); return explain(this._db(), c, v) }
}
class ChangeStreamCursor extends Cursor {
  constructor(c, cmd, where, wait) { super(c); hidden(this, { _cmd: cmd, _where: where, _wait: wait ?? 1000, _token: undefined }) }
  _command() { return this._cmd }
  _size(n) { this._cmd.cursor = { batchSize: n } }
  _take(r) { super._take(r); this._token = r.cursor.postBatchResumeToken }
  _one() { const d = super._one(); this._token = d._id; return d }
  getResumeToken() { return this._token }
  _page() { throw new MongoshInvalidInputError('A change stream goes on for ever. Use tryNext(), or loop with next()') }
}
const explain = (db, cmd, verbosity) => {
  if (verbosity === true) verbosity = 'allPlansExecution';
  return db._run({ explain: cmd, verbosity: verbosity || 'queryPlanner' });
};

// ---- databases ----

const userOptions = ({ user, pwd, passwordDigestor, ...rest }) => rest;
class Database {
  constructor(mongo, name) {
    if (typeof name != 'string' || !name || /[\/\\. "$\0]/.test(name) && name != '$external') throw new MongoshInvalidInputError(`Invalid database name: ${name}`);
    hidden(this, { _m: mongo, _name: name, _s: null, _db: this });
  }
  _run(cmd) { return this._m._run(this._name, cmd, this._s) }
  _any(name) { return new Collection(this, name) }
  toString() { return this._name }
  getName() { return this._name }
  getMongo() { return this._m }
  getSession() { return this._s }
  getCollection(name) { return new Collection(this, need(name, 'the name of a collection')) }
  getSiblingDB(name) { const d = new Database(this._m, name); d._s = this._s; return d }
  getSisterDB(name) { return this.getSiblingDB(name) }
  runCommand(c, o) { return this._run(typeof c == 'string' && isDoc(o) ? put({ [c]: 1 }, o) : command(c)) }
  adminCommand(c) { return this._m._run('admin', command(c), this._s) }
  aggregate(...a) { return aggregate(this, 1, a) }
  watch(pipeline, o) { return this._watch(pipeline, o) }
  _watch(pipeline, o, coll = 1) {
    if (isDoc(pipeline)) pipeline = [pipeline];
    const { batchSize, maxAwaitTimeMS, collation, comment, ...stage } = o || {};
    const s = new ChangeStreamCursor({ _db: this }, put({ aggregate: coll, pipeline: [{ $changeStream: stage }, ...(pipeline || [])], cursor: put({}, { batchSize }) }, { collation, comment }), '', maxAwaitTimeMS);
    s._open();
    return s;
  }
  getCollectionInfos(filter = {}, o) { return new AggregationCursor({ _db: this }, put({ listCollections: 1, filter }, o)).toArray() }
  getCollectionNames() { return this.getCollectionInfos({}, { nameOnly: true, authorizedCollections: true }).map(c => c.name) }
  createCollection(name, o) { const r = this._run(put({ create: need(name, 'the name of a collection') }, o)); return r.ok === 1 ? { ok: 1 } : r }
  createView(name, viewOn, pipeline, o) { return this.createCollection(name, put({ viewOn, pipeline: isDoc(pipeline) ? [pipeline] : pipeline || [] }, o)) }
  createEncryptedCollection() { throw new MongoError('KalkiDB has no encrypted collections') }
  dropDatabase(writeConcern) { const r = this._run(put({ dropDatabase: 1 }, { writeConcern })); return { ok: num(r.ok), dropped: r.dropped ?? this._name } }
  stats(o) { return this._run(typeof o == 'number' ? { dbStats: 1, scale: o } : put({ dbStats: 1 }, o)) }
  serverStatus(o) { return this.adminCommand(put({ serverStatus: 1 }, o)) }
  serverBuildInfo() { return this.adminCommand({ buildInfo: 1 }) }
  serverCmdLineOpts() { return this.adminCommand({ getCmdLineOpts: 1 }) }
  version() { return this.serverBuildInfo().version }
  hostInfo() { return this.adminCommand({ hostInfo: 1 }) }
  hello() { return this._run({ hello: 1 }) }
  isMaster() { return this._run({ isMaster: 1 }) }
  rotateCertificates(message) { return this.adminCommand(put({ rotateCertificates: 1 }, { message })) }
  listCommands() { return this._run({ listCommands: 1 }).commands }
  commandHelp(name) { return this._run({ [need(name, 'the name of a command')]: 1, help: true }).help }
  currentOp(o) {
    const all = o === true || isDoc(o) && o.$all, own = isDoc(o) && o.$ownOps;
    const { $all, $ownOps, ...filter } = isDoc(o) ? o : {};
    return { inprog: this.getSiblingDB('admin').aggregate([{ $currentOp: { allUsers: !own, idleConnections: all, truncateOps: false } }, { $match: filter }]).toArray(), ok: 1 };
  }
  killOp(op) { return this.adminCommand({ killOp: 1, op }) }
  fsyncLock() { return this.adminCommand({ fsync: 1, lock: true }) }
  fsyncUnlock() { return this.adminCommand({ fsyncUnlock: 1 }) }
  shutdownServer(o) { return this.adminCommand(put({ shutdown: 1 }, o)) }
  getProfilingStatus() { return this._run({ profile: -1 }) }
  setProfilingLevel(level, o) { return this._run(put({ profile: level }, typeof o == 'number' ? { slowms: o } : o)) }
  setLogLevel(level, component) {
    let v = { verbosity: level };
    if (component) for (const k of component.split('.').reverse()) v = { [k]: v };
    return this.adminCommand({ setParameter: 1, logComponentVerbosity: v });
  }
  getLogComponents() { return this._m.getLogComponents() }
  getLastError() { return null }
  // who may do what
  auth(user, pwd) {
    const o = isDoc(user) ? user : { user, pwd };
    __auth(this._m._n, need(o.user, 'the name of a user'), this._name, o.pwd ?? passwordPrompt(), o.mechanism);
    return { ok: 1 };
  }
  logout() { this._run({ logout: 1 }); __logout(this._m._n); return { ok: 1 } }
  createUser(u, writeConcern) { needDoc(u, 'the user'); return ok(this._run(put({ createUser: u.user, pwd: u.pwd, writeConcern }, userOptions(u)))) }
  updateUser(user, u, writeConcern) { return ok(this._run(put({ updateUser: user, pwd: u.pwd, writeConcern }, userOptions(u)))) }
  changeUserPassword(user, pwd) { return ok(this._run({ updateUser: user, pwd: pwd ?? passwordPrompt() })) }
  dropUser(user) { return ok(this._run({ dropUser: user })) }
  dropAllUsers() { return this._run({ dropAllUsersFromDatabase: 1 }) }
  getUser(user, o) { return this._run(put({ usersInfo: { user, db: this._name } }, o)).users[0] ?? null }
  getUsers(o) { return pick(this._run(put({ usersInfo: 1 }, o)), ['users', 'ok']) }
  grantRolesToUser(user, roles) { return ok(this._run({ grantRolesToUser: user, roles })) }
  revokeRolesFromUser(user, roles) { return ok(this._run({ revokeRolesFromUser: user, roles })) }
  createRole(r) { const { role, ...rest } = needDoc(r, 'the role'); return ok(this._run(put({ createRole: role }, rest))) }
  updateRole(role, r) { return ok(this._run(put({ updateRole: role }, r))) }
  dropRole(role) { return ok(this._run({ dropRole: role })) }
  dropAllRoles() { return this._run({ dropAllRolesFromDatabase: 1 }) }
  getRole(role, o) { return this._run(put({ rolesInfo: { role, db: this._name } }, o)).roles[0] ?? null }
  getRoles(o) { return pick(this._run(put({ rolesInfo: 1 }, o)), ['roles', 'ok']) }
  grantRolesToRole(role, roles) { return ok(this._run({ grantRolesToRole: role, roles })) }
  revokeRolesFromRole(role, roles) { return ok(this._run({ revokeRolesFromRole: role, roles })) }
  grantPrivilegesToRole(role, privileges) { return ok(this._run({ grantPrivilegesToRole: role, privileges })) }
  revokePrivilegesFromRole(role, privileges) { return ok(this._run({ revokePrivilegesFromRole: role, privileges })) }
  // the oplog
  getReplicationInfo() {
    const log = this.getSiblingDB('local').getCollection('oplog.rs'), s = log.stats();
    const end = n => log.find().sort({ $natural: n }).limit(1).next();
    const a = end(1), b = end(-1);
    if (!a) throw new MongoError('replication not detected. Is this a member of a replica set?');
    const secs = b.ts.t - a.ts.t;
    return { configuredLogSizeMB: num(s.maxSize) / 1048576, logSizeMB: num(s.maxSize) / 1048576, usedMB: Math.ceil(num(s.size) / 1048576 * 100) / 100, timeDiff: secs, timeDiffHours: Math.round(secs / 36) / 100,
      tFirst: new Date(a.ts.t * 1000).toString(), tLast: new Date(b.ts.t * 1000).toString(), now: new Date().toString() };
  }
  printReplicationInfo() {
    const i = this.getReplicationInfo();
    print(`configured oplog size\n'${i.configuredLogSizeMB} MB'\n---\nlog length start to end\n'${i.timeDiff} secs (${i.timeDiffHours} hrs)'\n---\noplog first event time\n'${i.tFirst}'\n---\noplog last event time\n'${i.tLast}'\n---\nnow\n'${i.now}'`);
  }
  printSecondaryReplicationInfo() {
    const m = this.adminCommand({ replSetGetStatus: 1 }).members, p = m.find(x => x.state == 1);
    for (const x of m.filter(x => x.state == 2)) {
      print(`source: ${x.name}\n${__inspect({ syncedTo: x.optimeDate.toString(), replLag: p ? `${(p.optimeDate - x.optimeDate) / 1000} secs behind the primary` : 'there is no primary' }, 0)}\n---`);
    }
  }
  printShardingStatus(verbose) { sh.status(verbose) }
  printCollectionStats() { for (const n of this.getCollectionNames()) { print(n); printjson(this.getCollection(n).stats()); print('---') } }
  help() { return help('database') }
}
const ok = r => put({ ok: num(r.ok) }, pick(r, ['writeConcernError']));

// ---- collections ----

const aggregate = (db, name, a) => {
  // the stages may come one by one, too
  let [pipeline, o] = Array.isArray(a[0]) ? a : [a, {}];
  const { cursor, batchSize, explain: ex, ...rest } = o || {};
  if (a.length == 0) pipeline = [];
  const c = new AggregationCursor({ _db: db }, put({ aggregate: name, pipeline, cursor: put(put({}, cursor), { batchSize }) }, rest));
  if (ex) return c.explain(ex);
  const end = pipeline[pipeline.length - 1];
  if (end && (end.$out || end.$merge)) c._open();
  return c;
};
/** Sends the parts of a write in as many commands as they need. Gives the replies, and stops at an error if they are in order. */
const send = (c, cmd, field, list, ordered = true) => {
  if (!list.length) throw new MongoshInvalidInputError('Nothing to write: the list is empty');
  const replies = [];
  let at = 0;
  for (const n of list.length > 1 ? __parts(list) : [1]) {
    const r = c._db._run(put({ ...cmd, [field]: list.length == n ? list : list.slice(at, at + n) }, { ordered }));
    if (r.writeErrors) for (const e of r.writeErrors) e.index += at;
    for (const u of r.upserted || []) u.index += at;
    replies.push(r); at += n;
    if (ordered && r.writeErrors) break;
  }
  return replies;
};
const total = (rs, k) => rs.reduce((n, r) => n + num(r[k]), 0);
/** Throws what went wrong with a single write. */
const single = (r, result) => {
  if (r.writeErrors && r.writeErrors.length) { const { index, ...e } = r.writeErrors[0]; throw new MongoServerError(e) }
  if (r.writeConcernError) throw new MongoWriteConcernError(r.writeConcernError, result);
  return result;
};
const acked = o => !(o && o.writeConcern && o.writeConcern.w === 0);
const withId = d => { needDoc(d, 'a document'); if (d._id === undefined) d._id = ObjectId(); return d };
const statement = (q, u, o, multi) => put({ q: need(q, 'filter'), u: need(u, 'update'), multi, upsert: !!(o && o.upsert) }, pick(o, ['collation', 'arrayFilters', 'hint', 'sort']));
const operators = u => { if (isDoc(u) && !Object.keys(u).every(k => k[0] == '$') || isDoc(u) && !Object.keys(u).length) throw new MongoInvalidArgumentError('Update document requires atomic operators, such as $set'); return u };
const whole = u => { if (Object.keys(needDoc(u, 'the replacement')).some(k => k[0] == '$')) throw new MongoInvalidArgumentError('Replacement document must not contain atomic operators'); return u };
const common = ['writeConcern', 'let', 'comment', 'maxTimeMS', 'bypassDocumentValidation'];
const indexName = key => typeof key == 'string' ? key : Object.keys(key).map(k => `${k}_${key[k]}`).join('_');

class Collection {
  constructor(db, name) {
    if (typeof name != 'string' || !name) throw new MongoshInvalidInputError(`Invalid collection name: ${name}`);
    hidden(this, { _db: db, _name: name });
  }
  _any(name) { return new Collection(this._db, `${this._name}.${name}`) }
  toString() { return this.getFullName() }
  getName() { return this._name }
  getFullName() { return `${this._db._name}.${this._name}` }
  getDB() { return this._db }
  getMongo() { return this._db._m }
  getCollection(name) { return this._any(name) }
  // reading
  find(filter, projection, o) {
    const { sort, limit, skip, projection: p2, ...rest } = o || {};
    return new FindCursor(this, put({ find: this._name, filter: filter ?? {} }, { projection: projection ?? p2, sort, skip, limit, ...rest }));
  }
  findOne(filter, projection, o) { return this.find(filter, projection, o).limit(-1).next() }
  aggregate(...a) { return aggregate(this._db, this._name, a) }
  distinct(key, query, o) { return this._db._run(put({ distinct: this._name, key: need(key, 'field'), query: query ?? {} }, o)).values }
  count(query, o) { return num(this._db._run(put({ count: this._name, query: query ?? {} }, o)).n) }
  countDocuments(filter, o) {
    const { skip, limit, ...rest } = o || {}, p = [{ $match: filter ?? {} }];
    if (skip) p.push({ $skip: skip });
    if (limit) p.push({ $limit: limit });
    const d = this.aggregate([...p, { $group: { _id: 1, n: { $sum: 1 } } }], rest).next();
    return d ? num(d.n) : 0;
  }
  estimatedDocumentCount(o) { return num(this._db._run(put({ count: this._name }, o)).n) }
  explain(v) { return new Explainable(this, v) }
  watch(pipeline, o) { return this._db._watch(pipeline, o, this._name) }
  mapReduce(map, reduce, o) {
    const r = this._db._run(put({ mapReduce: this._name, map: String(map), reduce: String(reduce) }, typeof o == 'string' ? { out: o } : put({}, { ...o, finalize: o && o.finalize && String(o.finalize) })));
    return r;
  }
  // writing
  insertOne(doc, o) {
    withId(need(doc, 'document'));
    const [r] = send(this, put({ insert: this._name }, pick(o, common)), 'documents', [doc]);
    return single(r, { acknowledged: acked(o), insertedId: doc._id });
  }
  insertMany(docs, o) {
    if (!Array.isArray(docs)) throw new MongoshInvalidInputError('insertMany needs an array of documents');
    return bulk(this, docs.map(document => ({ insertOne: { document } })), o, r => ({ acknowledged: r.acknowledged, insertedIds: r.insertedIds }));
  }
  insert(docs, o) { return this.insertMany(Array.isArray(docs) ? docs : [need(docs, 'document')], o) }
  _update(q, u, o, multi) {
    const [r] = send(this, put({ update: this._name }, pick(o, common)), 'updates', [statement(q, u, o, multi)]);
    const id = r.upserted && r.upserted.length ? r.upserted[0]._id : null;
    return single(r, { acknowledged: acked(o), insertedId: id, matchedCount: num(r.n) - (id === null ? 0 : 1), modifiedCount: num(r.nModified), upsertedCount: id === null ? 0 : 1 });
  }
  updateOne(q, u, o) { return this._update(q, operators(need(u, 'update')), o, false) }
  updateMany(q, u, o) { return this._update(q, operators(need(u, 'update')), o, true) }
  replaceOne(q, u, o) { return this._update(q, whole(need(u, 'replacement')), o, false) }
  update(q, u, o) { o = o === true ? { upsert: true } : o || {}; return this._update(q, need(u, 'update'), o, !!o.multi) }
  save() { throw new MongoshInvalidInputError('Collection.save() is gone: use insertOne, updateOne or replaceOne with upsert') }
  _delete(q, o, limit) {
    const [r] = send(this, put({ delete: this._name }, pick(o, common)), 'deletes', [put({ q: need(q, 'filter'), limit }, pick(o, ['collation', 'hint']))]);
    return single(r, { acknowledged: acked(o), deletedCount: num(r.n) });
  }
  deleteOne(q, o) { return this._delete(q, o, 1) }
  deleteMany(q, o) { return this._delete(q, o, 0) }
  remove(q, o) { return this._delete(q, isDoc(o) ? o : {}, (isDoc(o) ? o.justOne : o) ? 1 : 0) }
  bulkWrite(list, o) { return bulk(this, need(list, 'operations'), o, r => r) }
  findAndModify(o) { return this._modify(needDoc(o, 'what to find and modify')).value ?? null }
  _modify(o) { const r = this._db._run(put({ findAndModify: this._name }, o)); return single(r, r) }
  _find1(q, more, o) {
    const { projection, returnDocument, returnNewDocument, returnOriginal, includeResultMetadata, ...rest } = o || {};
    const fresh = returnDocument ? returnDocument == 'after' : returnNewDocument ?? (returnOriginal === undefined ? undefined : !returnOriginal);
    const r = this._modify(put({ query: need(q, 'filter'), ...more }, { new: more.remove ? undefined : fresh, fields: projection, ...rest }));
    return includeResultMetadata ? r : r.value ?? null;
  }
  findOneAndUpdate(q, u, o) { return this._find1(q, { update: operators(need(u, 'update')) }, o) }
  findOneAndReplace(q, u, o) { return this._find1(q, { update: whole(need(u, 'replacement')) }, o) }
  findOneAndDelete(q, o) { return this._find1(q, { remove: true }, o) }
  initializeOrderedBulkOp() { return new Bulk(this, true) }
  initializeUnorderedBulkOp() { return new Bulk(this, false) }
  // indexes
  createIndex(key, o, commitQuorum) { return this.createIndexes([need(key, 'the fields of the index')], o, commitQuorum)[0] }
  ensureIndex(key, o) { return this.createIndex(key, o) }
  createIndexes(keys, o, commitQuorum) {
    const { commitQuorum: c2, maxTimeMS, ...rest } = o || {};
    const indexes = keys.map(k => { if (typeof k == 'string') k = { [k]: 1 }; return put({ key: k, name: indexName(k) }, rest) });
    this._db._run(put({ createIndexes: this._name, indexes }, { commitQuorum: commitQuorum ?? c2, maxTimeMS }));
    return indexes.map(i => i.name);
  }
  getIndexes() {
    try { return new AggregationCursor({ _db: this._db }, { listIndexes: this._name, cursor: {} }).toArray() } catch (e) { if (e.code == 26) return []; throw e }
  }
  getIndices() { return this.getIndexes() }
  getIndexSpecs() { return this.getIndexes() }
  getIndexKeys() { return this.getIndexes().map(i => i.key) }
  dropIndex(index) {
    if (index === '*') throw new MongoshInvalidInputError("To drop all indexes, use dropIndexes()");
    return this.dropIndexes(need(index, 'index'));
  }
  dropIndexes(index = '*') { return this._db._run({ dropIndexes: this._name, index }) }
  reIndex() { return this._db._run({ reIndex: this._name }) }
  _hide(index, hidden) { return this._db._run({ collMod: this._name, index: { [typeof index == 'string' ? 'name' : 'keyPattern']: need(index, 'index'), hidden } }) }
  hideIndex(index) { return this._hide(index, true) }
  unhideIndex(index) { return this._hide(index, false) }
  // the collection itself
  drop(o) { try { this._db._run(put({ drop: this._name }, o)); return true } catch (e) { if (e.code == 26) return false; throw e } }
  exists() { return this._db.getCollectionInfos({ name: this._name })[0] ?? null }
  renameCollection(name, dropTarget = false) { return ok(this._db.adminCommand({ renameCollection: this.getFullName(), to: `${this._db._name}.${need(name, 'the new name')}`, dropTarget: !!dropTarget })) }
  stats(o) { return this._db._run(put({ collStats: this._name }, typeof o == 'number' ? { scale: o } : pick(o, ['scale']))) }
  dataSize() { return num(this.stats().size) }
  storageSize() { return num(this.stats().storageSize) }
  totalIndexSize() { return num(this.stats().totalIndexSize) }
  totalSize() { const s = this.stats(); return num(s.storageSize) + num(s.totalIndexSize) }
  isCapped() { return !!this.stats().capped }
  convertToCapped(size) { return this._db._run({ convertToCapped: this._name, size }) }
  validate(o) { return this._db._run(put({ validate: this._name }, typeof o == 'boolean' ? { full: o } : o)) }
  runCommand(c, o) { return this._db._run(typeof c == 'string' ? put({ [c]: this._name }, o) : c) }
  latencyStats(o) { return this.aggregate([{ $collStats: { latencyStats: o || {} } }]).toArray() }
  analyzeShardKey(key, o) { return this._db.adminCommand(put({ analyzeShardKey: this.getFullName(), key }, o)) }
  getPlanCache() {
    const c = this;
    return { clear: () => c._db._run({ planCacheClear: c._name }), clearPlansByQuery: (query, projection, sort) => c._db._run(put({ planCacheClear: c._name, query }, { projection, sort })),
      list: (p = []) => c.aggregate([{ $planCacheStats: {} }, ...p]).toArray() };
  }
  getShardDistribution() {
    const conf = this._db.getSiblingDB('config'), id = conf.collections.findOne({ _id: this.getFullName() });
    if (!id) throw new MongoshInvalidInputError(`Collection ${this._name} is not sharded`);
    const s = this.stats().shards || {}, r = {};
    for (const k of Object.keys(s)) r[`Shard ${k}`] = { data: bytes(num(s[k].size)), docs: num(s[k].count), chunks: conf.chunks.countDocuments({ uuid: id.uuid, shard: k }) };
    return r;
  }
  help() { return help('collection') }
}

/** Says how a command would run instead of running it. */
class Explainable {
  constructor(c, v) { hidden(this, { _c: c, _v: v }) }
  _is(cmd) { return explain(this._c._db, cmd, this._v) }
  find(...a) { const c = this._c.find(...a), v = this._v; hidden(c, { _page() { return c.explain(v) }, finish() { return c.explain(v) }, next() { return c.explain(v) } }); return c }
  findOne(q, p) { return this._is(this._c.find(q, p).limit(-1)._command()) }
  aggregate(...a) {
    const [pipeline, o] = Array.isArray(a[0]) ? a : [a, {}], { cursor, batchSize, explain, ...rest } = o || {};
    return this._is(put({ aggregate: this._c._name, pipeline, cursor: {} }, rest));
  }
  count(query = {}, o) { return this._is(put({ count: this._c._name, query }, o)) }
  distinct(key, query = {}, o) { return this._is(put({ distinct: this._c._name, key, query }, o)) }
  update(q, u, o = {}) { return this._is({ update: this._c._name, updates: [statement(q, u, o, !!o.multi)] }) }
  updateOne(q, u, o) { return this.update(q, u, o) }
  updateMany(q, u, o) { return this.update(q, u, { ...o, multi: true }) }
  remove(q, o) { return this._is({ delete: this._c._name, deletes: [{ q, limit: (isDoc(o) ? o.justOne : o) ? 1 : 0 }] }) }
  deleteOne(q) { return this.remove(q, true) }
  deleteMany(q) { return this.remove(q) }
  findAndModify(o) { return this._is(put({ findAndModify: this._c._name }, o)) }
  getCollection() { return this._c }
  getVerbosity() { return this._v }
  setVerbosity(v) { this._v = v }
  toString() { return `Explainable(${this._c})` }
}

// ---- many writes at once ----

const kinds = {
  insertOne: x => ['insert', withId(x.document ?? x)],
  updateOne: x => ['update', statement(x.filter, operators(need(x.update, 'update')), x, false)],
  updateMany: x => ['update', statement(x.filter, operators(need(x.update, 'update')), x, true)],
  replaceOne: x => ['update', statement(x.filter, whole(need(x.replacement, 'replacement')), x, false)],
  deleteOne: x => ['delete', put({ q: need(x.filter, 'filter'), limit: 1 }, pick(x, ['collation', 'hint']))],
  deleteMany: x => ['delete', put({ q: need(x.filter, 'filter'), limit: 0 }, pick(x, ['collation', 'hint']))],
};
const fields = { insert: 'documents', update: 'updates', delete: 'deletes' };
const bulk = (c, list, o, shape) => {
  if (!list.length) throw new MongoInvalidArgumentError('Invalid BulkOperation, Batch cannot be empty');
  const ordered = !(o && o.ordered === false), groups = [], ids = {};
  list.forEach((x, i) => {
    const k = Object.keys(needDoc(x, 'an operation'))[0];
    if (!has(kinds, k)) throw new MongoshInvalidInputError(`Unknown operation: ${k}. Use ${Object.keys(kinds).join(', ')}`);
    const [cmd, part] = kinds[k](x[k]);
    // in order, only neighbours can go together
    let g = ordered ? groups[groups.length - 1] : groups.find(g => g.cmd == cmd);
    if (!g || g.cmd != cmd) groups.push(g = { cmd, list: [], at: [] });
    g.list.push(part); g.at.push(i);
    if (cmd == 'insert') ids[i] = part._id;
  });
  const r = { acknowledged: acked(o), insertedCount: 0, insertedIds: ids, matchedCount: 0, modifiedCount: 0, deletedCount: 0, upsertedCount: 0, upsertedIds: {} }, errors = [], tried = new Set();
  let concern;
  for (const g of groups) {
    const rs = send(c, put({ [g.cmd]: c._name }, pick(o, common)), fields[g.cmd], g.list, ordered);
    const n = total(rs, 'n');
    for (const x of rs) {
      for (const u of x.upserted || []) { r.upsertedIds[g.at[u.index]] = u._id; r.upsertedCount++; if (g.cmd == 'update') r.matchedCount-- }
      for (const e of x.writeErrors || []) errors.push({ ...e, index: g.at[e.index] });
      concern = x.writeConcernError ?? concern;
    }
    if (g.cmd == 'insert') r.insertedCount += n;
    else if (g.cmd == 'delete') r.deletedCount += n;
    else { r.matchedCount += n; r.modifiedCount += total(rs, 'nModified') }
    g.at.forEach(i => tried.add(i));
    if (ordered && errors.length) break;
  }
  if (errors.length) {
    // only what was really inserted
    const first = ordered ? errors[0].index : Infinity;
    for (const i of Object.keys(ids)) if (!tried.has(Number(i)) || Number(i) >= first || errors.some(e => e.index == i)) delete ids[i];
    throw new MongoBulkWriteError(errors, r);
  }
  if (concern) throw new MongoWriteConcernError(concern, r);
  return shape(r);
};
class Bulk {
  constructor(c, ordered) { hidden(this, { _c: c, _ordered: ordered, _list: [], _done: false }) }
  insert(document) { this._list.push({ insertOne: { document } }); return this }
  find(filter) {
    const b = this, o = {}, add = (k, x) => { b._list.push({ [k]: { filter, ...o, ...x } }); return b };
    const f = {
      upsert: () => { o.upsert = true; return f }, collation: x => { o.collation = x; return f }, hint: x => { o.hint = x; return f }, arrayFilters: x => { o.arrayFilters = x; return f },
      update: update => add('updateMany', { update }), updateOne: update => add('updateOne', { update }), replaceOne: replacement => add('replaceOne', { replacement }),
      delete: () => add('deleteMany'), remove: () => add('deleteMany'), deleteOne: () => add('deleteOne'), removeOne: () => add('deleteOne'),
    };
    return f;
  }
  execute(writeConcern) {
    if (this._done) throw new MongoError('Batch cannot be re-executed');
    this._done = true;
    return this._c.bulkWrite(this._list, put({ ordered: this._ordered }, { writeConcern }));
  }
  toJSON() {
    const n = k => this._list.filter(x => Object.keys(x)[0].startsWith(k)).length;
    return { nInsertOps: n('insert'), nUpdateOps: n('update') + n('replace'), nRemoveOps: n('delete') };
  }
  toString() { return JSON.stringify(this.toJSON()) }
}

// ---- replica sets and clusters ----

const admin = c => G.db.adminCommand(c);
const reconfig = f => { const c = rs.conf(); f(c); c.version++; return admin({ replSetReconfig: c }) };
const rs = {
  initiate: c => admin({ replSetInitiate: c ?? {} }),
  status: () => admin({ replSetGetStatus: 1 }),
  conf: () => admin({ replSetGetConfig: 1 }).config,
  config: () => rs.conf(),
  reconfig: (c, o) => admin(put({ replSetReconfig: { ...c, version: (rs.conf().version || 0) + 1 } }, o)),
  add: (m, arbiterOnly) => reconfig(c => {
    const x = typeof m == 'string' ? put({ host: m }, { arbiterOnly }) : { ...m };
    if (x._id === undefined) x._id = Math.max(...c.members.map(y => y._id)) + 1;
    c.members.push(x);
  }),
  addArb: host => rs.add(host, true),
  remove: host => reconfig(c => {
    const n = c.members.length;
    c.members = c.members.filter(m => m.host != host);
    if (c.members.length == n) throw new MongoshInvalidInputError(`Couldn't find ${host} in ${c._id}`);
  }),
  stepDown: (secs = 60, catchUp) => admin(put({ replSetStepDown: secs }, { secondaryCatchUpPeriodSecs: catchUp })),
  freeze: secs => admin({ replSetFreeze: secs }),
  syncFrom: host => admin({ replSetSyncFrom: host }),
  hello: () => G.db.hello(),
  isMaster: () => G.db.isMaster(),
  secondaryOk: () => G.db.getMongo().setSecondaryOk(),
  printReplicationInfo: () => G.db.printReplicationInfo(),
  printSecondaryReplicationInfo: () => G.db.printSecondaryReplicationInfo(),
  help: () => help('rs'),
};
const conf = () => G.db.getSiblingDB('config');
const sh = {
  status() {
    const c = conf(), v = c.getCollection('version').findOne();
    if (!v || G.db.hello().msg != 'isdbgrid') throw new MongoshInvalidInputError('This is not a sharded cluster: connect to its router, which is started with --configdb');
    const databases = c.databases.find().sort({ _id: 1 }).toArray().map(d => {
      const collections = {};
      for (const k of c.collections.find({ _id: { $gte: `${d._id}.`, $lt: `${d._id}/` } }).sort({ _id: 1 })) {
        const chunks = {};
        for (const x of c.chunks.aggregate([{ $match: { uuid: k.uuid } }, { $group: { _id: '$shard', n: { $sum: 1 } } }, { $sort: { _id: 1 } }])) chunks[x._id] = x.n;
        collections[k._id] = { shardKey: k.key, unique: !!k.unique, balancing: !k.noBalance, chunks, tags: c.tags.find({ ns: k._id }).toArray().map(t => ({ tag: t.tag, min: t.min, max: t.max })) };
      }
      return { database: d, collections };
    });
    const s = { shards: c.shards.find().sort({ _id: 1 }).toArray(), balancer: { enabled: sh.getBalancerState(), running: sh.isBalancerRunning().inBalancerRound ? 'yes' : 'no' }, databases };
    for (const [title, x] of [['shardingVersion', v], ['shards', s.shards], ['balancer', s.balancer], ['databases', databases]]) print(`${title}\n${__inspect(x, 3)}\n---`);
  },
  addShard: s => admin({ addShard: s }),
  removeShard: s => admin({ removeShard: s }),
  listShards: () => admin({ listShards: 1 }).shards,
  enableSharding: (db, primaryShard) => admin(put({ enableSharding: db }, { primaryShard })),
  shardCollection: (ns, key, unique, o) => admin(put(put({ shardCollection: ns, key }, isDoc(unique) ? unique : { unique }), o)),
  reshardCollection: (ns, key, unique, o) => admin(put(put({ reshardCollection: ns, key }, isDoc(unique) ? unique : { unique }), o)),
  commitReshardCollection: ns => admin({ commitReshardCollection: ns }),
  abortReshardCollection: ns => admin({ abortReshardCollection: ns }),
  unshardCollection: (ns, toShard) => admin(put({ unshardCollection: ns }, { toShard })),
  moveCollection: (ns, toShard) => admin({ moveCollection: ns, toShard }),
  isSharded: ns => !!conf().collections.findOne({ _id: ns ?? '' }),
  moveChunk: (ns, find, to) => admin({ moveChunk: ns, find, to }),
  moveRange: (ns, toShard, min, max) => admin(put({ moveRange: ns, toShard }, { min, max })),
  splitAt: (ns, middle) => admin({ split: ns, middle }),
  splitFind: (ns, find) => admin({ split: ns, find }),
  startBalancer: () => admin({ balancerStart: 1 }),
  stopBalancer: () => admin({ balancerStop: 1 }),
  setBalancerState: on => on ? sh.startBalancer() : sh.stopBalancer(),
  getBalancerState: () => admin({ balancerStatus: 1 }).mode != 'off',
  isBalancerRunning: () => admin({ balancerStatus: 1 }),
  balancerCollectionStatus: ns => admin({ balancerCollectionStatus: ns }),
  enableBalancing: ns => admin({ configureCollectionBalancing: ns, enableBalancing: true }),
  disableBalancing: ns => admin({ configureCollectionBalancing: ns, enableBalancing: false }),
  addShardToZone: (shard, zone) => admin({ addShardToZone: shard, zone }),
  removeShardFromZone: (shard, zone) => admin({ removeShardFromZone: shard, zone }),
  updateZoneKeyRange: (ns, min, max, zone) => admin({ updateZoneKeyRange: ns, min, max, zone }),
  removeRangeFromZone: (ns, min, max) => admin({ updateZoneKeyRange: ns, min, max, zone: null }),
  help: () => help('sh'),
};
sh.addShardTag = sh.addShardToZone; sh.removeShardTag = sh.removeShardFromZone; sh.addTagRange = sh.updateZoneKeyRange; sh.removeTagRange = sh.removeRangeFromZone;

// ---- types ----

const alias = (f, proto, more) => { f.prototype = proto; return Object.assign(f, more) };
const wide = n => { const v = BigInt(n); return NumberLong(v.toString()) };
class Double { }
class Int32 { }
Object.assign(G, {
  Long: alias(function Long(v = 0) { return typeof v == 'bigint' ? wide(v) : NumberLong(v) }, NumberLong.prototype, { fromNumber: n => NumberLong(Math.trunc(n)), fromString: s => NumberLong(s), fromInt: n => NumberLong(n), fromBigInt: wide, isLong: x => x instanceof NumberLong,
    MAX_VALUE: NumberLong('9223372036854775807'), MIN_VALUE: NumberLong('-9223372036854775808'), ZERO: NumberLong(0), ONE: NumberLong(1) }),
  Decimal128: alias(function Decimal128(v) { return NumberDecimal(v) }, NumberDecimal.prototype, { fromString: s => NumberDecimal(s) }),
  Int32: alias(function Int32(v) { return NumberInt(v) }, NumberInt.prototype),
  Double: alias(function Double(v) { return __double(Number(v), Double.prototype) }, { valueOf() { return __number(this) }, toString() { return String(__number(this)) }, toJSON() { return __number(this) } }),
  Binary: alias(function Binary(b, t = 0) { return BinData(t, b ?? '') }, BinData.prototype, { createFromBase64: (s, t = 0) => BinData(t, s), createFromHexString: (s, t = 0) => HexData(t, s) }),
  BSONRegExp: (p, f) => RegExp(p, f),
  EJSON: {
    stringify: (v, f, indent, o) => { if (isDoc(f)) [f, indent, o] = [null, 0, f]; else if (isDoc(indent)) [indent, o] = [0, indent]; return __ejson(v, !(o && o.relaxed === false), typeof indent == 'number' ? ' '.repeat(indent) : indent || '') },
    parse: s => __unjson(s),
    serialize: v => JSON.parse(__ejson(v, false, '')), deserialize: v => __unjson(JSON.stringify(v)),
  },
});

// ---- the shell's own words ----

const settings = { displayBatchSize: 20 };
const config = {
  get: k => settings[k],
  set: (k, v) => {
    if (!has(settings, k)) throw new MongoshInvalidInputError(`There is no setting ${k}. There are: ${Object.keys(settings).join(', ')}`);
    if (!(Number.isInteger(v) && v > 0)) throw new MongoshInvalidInputError(`${k} has to be a whole number from 1`);
    settings[k] = v; return `Setting "${k}" has been changed`;
  },
  reset: k => config.set(k, 20),
};
const bytes = n => { const u = ['B', 'KiB', 'MiB', 'GiB', 'TiB', 'PiB']; let i = 0; while (n >= 1024 && i < 5) { n /= 1024; i++ } return `${i ? n.toFixed(2) : n} ${u[i]}` };
const table = rows => rows.map(r => `${r[0].padEnd(Math.max(...rows.map(x => x[0].length)))}  ${r[1].padStart(Math.max(...rows.map(x => x[1].length)))}`.trimEnd()).join('\n');
const shows = {
  dbs: () => table(G.db.getMongo().getDBs().databases.map(d => [d.name, bytes(num(d.sizeOnDisk))])),
  collections: () => {
    const kind = c => c.type == 'view' ? '[view]' : c.type == 'timeseries' ? '[time-series]' : '';
    return table(G.db.getCollectionInfos({}, { nameOnly: true, authorizedCollections: true }).sort((a, b) => a.name < b.name ? -1 : 1).map(c => [c.name, kind(c)]));
  },
  users: () => G.db.getUsers().users,
  roles: () => G.db.getRoles({ showBuiltinRoles: true }).roles,
  profile: () => {
    const l = G.db.getCollection('system.profile').find().sort({ $natural: -1 }).limit(5).toArray();
    return l.length ? l : 'db.system.profile is empty.\nUse db.setProfilingLevel(1) or (2) to note slow commands, or all of them';
  },
  logs: () => G.db.adminCommand({ getLog: '*' }).names,
  log: name => G.db.adminCommand({ getLog: name || 'global' }).log.join('\n'),
};
shows.databases = shows.dbs; shows.tables = shows.collections;
let last = null;
const words = {
  use(name) {
    need(name, 'the name of a database');
    if (G.db.getName() == name) return `already on db ${name}`;
    G.db = G.db.getSiblingDB(name);
    return `switched to db ${name}`;
  },
  show(what, ...a) {
    if (!has(shows, what ?? '')) throw new MongoshInvalidInputError(`${what ? `'${what}' is not a valid argument for "show"` : '"show" needs to know what'}. Use one of: ${Object.keys(shows).join(', ')}`);
    return shows[what](...a);
  },
  it: () => last ? last : 'no cursor',
  help: (...a) => a.length ? help(a[0]) : help('shell'),
  exit: n => __quit(num(n)), quit: n => __quit(num(n)), cls: () => __cls(),
};
const page = c => {
  const p = c._page();
  // an Explainable gives a plan instead of documents
  if (!has(p, 'list')) return __inspect(p, 3);
  last = p.more ? c : null;
  return p.list.length || p.more ? __inspect(p.list, 3) + (p.more ? '\nType "it" for more' : '') : '';
};
const HELP = {
  shell: ['What can be typed here', [
    ['show dbs', 'the databases, and how large they are'], ['use <name>', 'change to a database, which need not exist yet'], ['show collections', 'the collections of this database'], ['show users', 'its users'],
    ['show roles', 'the roles that users can have'], ['show profile', 'the newest slow commands'], ['show log <name>', 'the log, of which show logs lists the parts'], ['it', 'more documents of the last answer'],
    ['db.birds.find({ legs: 2 })', 'documents of the collection birds'], ['db.birds.insertOne({ name: "heron" })', 'a new document'], ['db.help()', 'what a database can do'], ['db.birds.help()', 'what a collection can do'],
    ['rs.help(), sh.help()', 'replica sets and sharded clusters'], ['load("file.js")', 'run a file'], ['Tab', 'completes names'], ['exit', 'leave, as Ctrl-D does']]],
  database: ['Methods of a database, db', [
    ['getCollectionNames(), getCollectionInfos()', 'its collections'], ['getCollection(name)', 'one whose name can\'t follow a dot'], ['createCollection(name, options)', 'with options, such as capped or a validator'],
    ['createView(name, source, pipeline)', 'a view'], ['aggregate(pipeline)', 'stages that need no collection'], ['getSiblingDB(name)', 'another database'], ['dropDatabase()', 'deletes all of it'], ['stats()', 'documents, sizes, indexes'],
    ['runCommand(command), adminCommand(command)', 'any command, and the answer as it is'], ['listCommands(), commandHelp(name)', 'which there are'], ['serverStatus(), version(), hostInfo()', 'about the server'], ['currentOp(), killOp(id)', 'what is running'],
    ['setProfilingLevel(level), getProfilingStatus()', 'noting slow commands'], ['createUser({ user, pwd, roles }), getUsers(), dropUser(name)', 'users; leave the password to passwordPrompt()'], ['auth(user, password), logout()', 'signing in'],
    ['createRole(role), getRoles(), grantRolesToUser(name, roles)', 'roles'], ['watch(pipeline)', 'changes as they happen'], ['getMongo().startSession()', 'a session, for transactions']]],
  collection: ['Methods of a collection, db.<name>', [
    ['find(filter, projection), findOne(...)', 'documents; add .sort(), .limit(), .skip(), .explain()'], ['countDocuments(filter), estimatedDocumentCount()', 'how many'], ['distinct(field, filter)', 'the values of a field'], ['aggregate(pipeline)', 'reports'],
    ['insertOne(doc), insertMany(docs)', 'new documents'], ['updateOne(filter, update), updateMany(...)', 'changes, such as { $set: { a: 1 } }'], ['replaceOne(filter, doc)', 'another document in its place'], ['deleteOne(filter), deleteMany(filter)', 'deletes documents'],
    ['findOneAndUpdate(...), findOneAndReplace(...), findOneAndDelete(...)', 'the same, and gives the document'], ['bulkWrite(operations)', 'many writes at once'], ['createIndex({ field: 1 }, options), getIndexes(), dropIndex(name)', 'indexes'],
    ['explain().find(filter)', 'how a query would run'], ['stats(), dataSize(), validate()', 'about the collection'], ['renameCollection(name), drop()', 'another name, or delete it'], ['watch(pipeline)', 'changes as they happen']]],
  rs: ['Replica sets, rs', [['initiate(config)', 'starts the set, which --replSet has named'], ['status(), conf(), hello()', 'how it is, and how it is set up'], ['add(host), addArb(host), remove(host)', 'members'], ['reconfig(config)', 'another setup'], ['stepDown(seconds)', 'lets another member be the primary'],
    ['printReplicationInfo(), printSecondaryReplicationInfo()', 'how far the oplog reaches, and who is behind'], ['secondaryOk()', 'read from a secondary']]],
  sh: ['Sharded clusters, sh', [['status()', 'shards, databases and chunks'], ['addShard(set), removeShard(name)', 'shards'], ['enableSharding(database)', ''], ['shardCollection("db.coll", key)', 'spreads a collection'], ['reshardCollection("db.coll", key)', 'by another key'], ['startBalancer(), stopBalancer(), isBalancerRunning()', 'the balancer'],
    ['addShardToZone(shard, zone), updateZoneKeyRange(ns, min, max, zone)', 'which data goes where'], ['moveChunk(ns, find, shard), splitAt(ns, middle)', 'by hand']]],
};
// (the console of the dashboard has no files, no Tab of this kind and nothing to leave)
if (typeof __here != 'undefined') HELP.shell[1] = HELP.shell[1].filter(r => !/^(load|Tab|exit)/.test(r[0]));
const help = what => {
  what = { db: 'database', coll: 'collection' }[what] ?? what;
  if (!has(HELP, what)) throw new MongoshInvalidInputError(`There is no help about ${what}. Try: help, db.help(), db.birds.help(), rs.help(), sh.help()`);
  const [title, rows] = HELP[what], w = Math.min(44, Math.max(...rows.map(r => r[0].length)));
  return `\n  ${title}:\n\n${rows.map(([a, b]) => a.length > w ? `    ${a}\n    ${''.padEnd(w)}  ${b}` : `    ${a.padEnd(w)}  ${b}`).join('\n')}\n`;
};
const text = (x, compact = 3) => typeof x == 'string' ? x : x instanceof Cursor ? page(x) : __inspect(x, compact);
const passwordPrompt = () => __password('Enter password');
Object.assign(G, {
  Mongo, rs, sh, config, passwordPrompt,
  connect: (uri, user, pwd) => { const m = new Mongo(uri), d = m.getDB(__info(m._n).db); if (user) d.auth(user, pwd); return d },
  print: (...a) => __print(a.map(x => text(x)).join(' ')),
  printjson: x => __print(typeof x == 'string' ? x : __inspect(x instanceof Cursor ? x.toArray() : x, 0)),
  tojson: x => typeof x == 'string' ? JSON.stringify(x) : __inspect(x, 3),
  load: f => { __load(need(f, 'the name of a file')); return true },
  quit: words.quit, exit: words.exit, cls: words.cls, help: x => help(x ?? 'shell'), version: () => __version,
  use: words.use, show: words.show,
  DBQuery: { get shellBatchSize() { return settings.displayBatchSize }, set shellBatchSize(n) { config.set('displayBatchSize', n) } },
  process: { exit: n => __quit(num(n)), env: __env(), argv: [], platform: 'linux' },
});
G.console = { log: G.print, info: G.print, debug: G.print, warn: (...a) => __warn(a.map(x => text(x)).join(' ')), error: (...a) => __warn(a.map(x => text(x)).join(' ')), table: G.print };

// ---- what src/terminal/shell.rs calls ----

Object.assign(G, {
  /** Waits for a promise. Everything else is there already. */
  __await(p) {
    if (!(p instanceof Promise)) return p;
    let s = 0, v;
    p.then(x => { s = 1; v = x }, e => { s = 2; v = e });
    __settle();
    if (s == 1) return v;
    if (s == 2) throw v;
    throw new MongoError('This promise never ends');
  },
  __word(name, ...a) { return words[name](...a) },
  /** What is shown of the value of a line, or nothing. */
  __show(v) { return v === undefined ? undefined : text(v) },
  /** The same as extended JSON. */
  __json(v, relaxed) { return v === undefined ? undefined : __ejson(v instanceof Cursor ? v.toArray() : typeof v == 'object' && v && v._any ? String(v) : v, relaxed, '  ') },
  __error(e) {
    if (!(e instanceof Error)) return `Error: ${text(e)}`;
    let s = `${e.name}${e.codeName ? `[${e.codeName}]` : ''}: ${e.message}`;
    if (e instanceof MongoBulkWriteError) s += `\nResult: ${__inspect(e.result, 3)}\nWrite Errors: ${__inspect(e.writeErrors.slice(0, 10).map(({ op, ...x }) => x), 3)}${e.writeErrors.length > 10 ? `\nand ${e.writeErrors.length - 10} more` : ''}`;
    else if (e.errInfo) s += `\nAdditional information: ${__inspect(e.errInfo, 3)}`;
    return s;
  },
  __errorJson: (e, relaxed) => __ejson(e instanceof Error ? { ...e, message: e.message, name: e.name } : { message: String(e) }, relaxed, '  '),
  __prompt() {
    const p = G.prompt;
    if (typeof p == 'function') return String(__await(p()));
    if (typeof p == 'string') return p;
    const i = __info(G.db._m._n);
    const s = G.db._s && G.db._s._on ? ' (transaction)' : '';
    return `${i.role ? `${i.role} ` : ''}${G.db}${s}> `;
  },
  __names(line) {
    const own = (C, up) => { const r = []; for (let p = C.prototype; p && p !== Object.prototype; p = up ? Object.getPrototypeOf(p) : null) r.push(...Object.getOwnPropertyNames(p)); return r.filter(n => /^[a-z]/.test(n) && n != 'constructor') };
    const colls = () => { try { return G.db.getCollectionNames().filter(n => /^[A-Za-z_$][\w$.]*$/.test(n)) } catch { return [] } };
    let m;
    if ((m = /^\s*use\s+(\S*)$/.exec(line))) { try { return [m[1], G.db.getMongo().getDBNames()] } catch { return [m[1], []] } }
    if ((m = /^\s*show\s+(\S*)$/.exec(line))) return [m[1], Object.keys(shows)];
    if ((m = /['"{,\s](\$\w*)$/.exec(line))) return [m[1], OPERATORS];
    if ((m = /\)\s*\.(\w*)$/.exec(line))) {
      const C = /\.getSiblingDB\([^()]*\)\.\w*$/.test(line) ? Database : /\.getCollection\([^()]*\)\.\w*$/.test(line) ? Collection : /\.aggregate\(/.test(line) ? AggregationCursor : /\.find\(/.test(line) ? FindCursor : null;
      return [m[1], C ? own(C, true) : []];
    }
    m = /([A-Za-z_$][\w$]*(?:\.[\w$]*)*)$/.exec(line);
    if (!m) return ['', []];
    const path = m[1].split('.'), end = path.pop();
    if (!path.length) return [end, [...Object.getOwnPropertyNames(G).filter(n => !n.startsWith('__')), ...(/^\s*\w*$/.test(line) ? Object.keys(words) : [])]];
    if (path[0] == 'db' && G.db instanceof Database) {
      const rest = path.slice(1).concat(end).join('.'), names = colls();
      if (path.length == 1) return [rest, [...own(Database), ...names]];
      const head = path.slice(1).join('.') + '.';
      return [end, [...own(Collection), ...names.filter(n => n.startsWith(head)).map(n => n.slice(head.length))]];
    }
    let v = G;
    for (const k of path) { const d = v !== null && typeof v == 'object' && !v._any && Object.getOwnPropertyDescriptor(v, k); if (!d || d.get) return [end, []]; v = d.value }
    if (v === null || v === undefined) return [end, []];
    if (v instanceof Cursor || v instanceof Session || v instanceof Mongo || v._any) return [end, own(v.constructor, true)];
    return [end, typeof v == 'object' ? Object.keys(v) : []];
  },
  __start(name, n) { G.db = new Database(new Mongo(null, n), name) },
});
const OPERATORS = ('$match $group $project $set $unset $sort $limit $skip $lookup $unwind $count $facet $bucket $bucketAuto $addFields $replaceRoot $replaceWith $sample $out $merge $unionWith $graphLookup $geoNear $setWindowFields $densify $fill $sortByCount $redact '
  + '$eq $ne $gt $gte $lt $lte $in $nin $and $or $nor $not $exists $type $regex $options $expr $elemMatch $size $all $mod $text $search $where $jsonSchema $geoWithin $geoIntersects $near $nearSphere '
  + '$inc $mul $min $max $push $pull $pullAll $addToSet $pop $rename $currentDate $setOnInsert $each $position $slice $bit '
  + '$sum $avg $first $last $cond $ifNull $switch $map $filter $reduce $concat $concatArrays $arrayElemAt $dateToString $dateTrunc $dateAdd $dateDiff $toString $toInt $toDouble $toDate $toObjectId $year $month $dayOfMonth $hour $multiply $divide $subtract $add $round $abs $literal $mergeObjects $objectToArray $arrayToObject $setUnion $setIntersection $strLenCP $toUpper $toLower $split $trim').split(' ');
__open([Database.prototype, Collection.prototype], (o, name) => name.startsWith('__') || o._any === undefined ? undefined : o._any(name));
})()
