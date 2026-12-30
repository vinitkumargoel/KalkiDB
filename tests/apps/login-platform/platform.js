// The login and access platform. It knows nothing of which server it talks to: ids, random values and the time come from outside.
import { sha } from './lib.js';

export const CI = { locale: 'en', strength: 2 };
const MIN = 60e3, HOUR = 60 * MIN, DAY = 24 * HOUR;
export class Refused extends Error { constructor(code) { super(code); this.code = code; } }

const ID = { bsonType: ['objectId', 'string'] };
const SCHEMAS = {
  users: { required: ['org', 'login', 'emails', 'status'], properties: {
    org: ID, login: { bsonType: 'string', minLength: 2, maxLength: 64, pattern: '^[^\\s@]+$' }, status: { enum: ['active', 'suspended', 'invited'] },
    emails: { bsonType: 'array', minItems: 1, uniqueItems: true, items: { bsonType: 'object', required: ['address', 'verified'], properties: { address: { bsonType: 'string', pattern: '^.+@.+$' }, verified: { bsonType: 'bool' } } } },
    mfa: { bsonType: 'array', maxItems: 4, items: { bsonType: 'object', required: ['kind'], oneOf: [{ properties: { kind: { enum: ['totp'] }, secret: { bsonType: 'string' } }, required: ['secret'] }, { properties: { kind: { enum: ['webauthn'] }, credential: { bsonType: 'string' }, counter: { bsonType: ['int', 'long', 'double'], minimum: 0 } }, required: ['credential', 'counter'] }] } } } },
  groups: { required: ['org', 'name', 'parents'], properties: { name: { bsonType: 'string', minLength: 1 }, parents: { bsonType: 'array', items: ID, uniqueItems: true } } },
  roles: { required: ['org', 'name', 'rules'], properties: { rules: { bsonType: 'array', items: { bsonType: 'object', required: ['effect', 'action', 'on'], additionalProperties: false, properties: { effect: { enum: ['allow', 'deny'] }, action: { bsonType: 'string' }, on: { bsonType: 'string' }, when: { bsonType: 'object' } } } } } },
};
const INDEXES = {
  orgs: [[{ slug: 1 }, { unique: true, collation: CI }], [{ 'domains.name': 1 }, { unique: true, collation: CI, partialFilterExpression: { 'domains.verified': true } }]],
  users: [[{ org: 1, login: 1 }, { unique: true, collation: CI, partialFilterExpression: { deletedAt: null }, name: 'login' }], [{ org: 1, 'emails.address': 1 }, { unique: true, collation: CI, name: 'email' }],
    [{ org: 1, status: 1, lastLogin: -1 }], [{ 'mfa.credential': 1 }, { unique: true, sparse: true }], [{ 'profile.$**': 1 }], [{ 'external.provider': 1, 'external.subject': 1 }, { unique: true, partialFilterExpression: { 'external.subject': { $exists: true } } }]],
  groups: [[{ org: 1, name: 1 }, { unique: true, collation: { locale: 'de', strength: 1 } }], [{ parents: 1 }]],
  members: [[{ user: 1, group: 1 }, { unique: true }], [{ group: 1 }], [{ until: 1 }, { expireAfterSeconds: 0 }]],
  roles: [[{ org: 1, name: 1 }, { unique: true, collation: CI }]],
  bindings: [[{ org: 1, subject: 1, role: 1, scope: 1 }, { unique: true }], [{ role: 1 }]],
  sessions: [[{ user: 1, lastSeen: -1 }], [{ family: 1 }], [{ org: 1, createdAt: 1 }], [{ expiresAt: 1 }, { expireAfterSeconds: 3600 }], [{ user: 1, 'device.id': 1 }, { unique: true, partialFilterExpression: { state: 'open' } }]],
  tokens: [[{ family: 1, gen: 1 }, { unique: true }], [{ expiresAt: 1 }, { expireAfterSeconds: 0 }], [{ state: 1, expiresAt: 1 }]],
  audit: [[{ org: 1, seq: 1 }, { unique: true }], [{ org: 1, at: -1, kind: 1 }], [{ 'who.user': 1, at: -1 }], [{ note: 'text', kind: 'text' }, { weights: { kind: 5 } }]],
  signing: [[{ state: 1 }, { unique: true, partialFilterExpression: { state: 'current' } }]],
  invites: [[{ org: 1, email: 1 }, { unique: true, collation: CI }], [{ expiresAt: 1 }, { expireAfterSeconds: 0 }]],
};

export class Platform {
  constructor(client, name) { this.client = client; this.db = client.db(name); this.c = new Proxy({}, { get: (_, k) => this.db.collection(String(k)) }); }

  async create() {
    for (const [name, s] of Object.entries(SCHEMAS)) await this.db.createCollection(name, { validator: { $jsonSchema: { bsonType: 'object', ...s } }, changeStreamPreAndPostImages: { enabled: true } });
    for (const n of ['sessions', 'tokens']) await this.db.createCollection(n, { changeStreamPreAndPostImages: { enabled: true } });
    for (const [n, l] of Object.entries(INDEXES)) for (const [k, o] of l) await this.c[n].createIndex(k, o);
    await this.db.createCollection('people', { viewOn: 'users', collation: CI, pipeline: [{ $match: { deletedAt: null } }, { $lookup: { from: 'orgs', localField: 'org', foreignField: '_id', as: 'o' } },
      { $set: { org: { $first: '$o.slug' }, mail: { $first: { $map: { input: { $filter: { input: '$emails', cond: '$$this.verified' } }, in: '$$this.address' } } }, mfa: { $size: { $ifNull: ['$mfa', []] } } } }, { $unset: ['o', 'password', 'emails'] }] });
    return this;
  }

  /** All or nothing, and again when the server says so. */
  async all(f) { const s = this.client.startSession(); try { return await s.withTransaction(() => f({ session: s }), { readConcern: { level: 'snapshot' }, writeConcern: { w: 'majority' } }); } finally { await s.endSession(); } }

  /** The audit history: each entry holds the hash of the one before it. */
  async note(o, org, kind, at, more) {
    const head = await this.c.heads.findOneAndUpdate({ _id: org }, { $inc: { seq: 1 }, $setOnInsert: { hash: '0' } }, { ...o, upsert: true, returnDocument: 'after' });
    const e = { _id: `${org}:${head.seq}`, org, seq: head.seq, kind, at, ...more, prev: head.hash };
    e.hash = sha(e.prev, org, head.seq, kind, at.toISOString(), JSON.stringify(more));
    await this.c.audit.insertOne(e, o);
    await this.c.heads.updateOne({ _id: org }, { $set: { hash: e.hash } }, o);
    return head.seq;
  }

  // ---- organizations and people
  addOrg(at, org) { return this.all(async o => { await this.c.orgs.insertOne({ plan: 'free', seats: { used: 0, max: 8 }, domains: [], ...org, createdAt: at }, o); await this.note(o, org._id, 'org.create', at, { note: `created ${org.name}` }); return org._id; }); }
  addUser(at, user) {
    return this.all(async o => {
      const r = await this.c.orgs.findOneAndUpdate({ _id: user.org, $expr: { $lt: ['$seats.used', '$seats.max'] } }, { $inc: { 'seats.used': 1 } }, { ...o, returnDocument: 'after', projection: { seats: 1 } });
      if (!r) throw new Refused('no seat');
      await this.c.users.insertOne({ status: 'active', failed: { count: 0 }, deletedAt: null, ...user, createdAt: at }, o);
      await this.note(o, user.org, 'user.create', at, { who: { user: user._id }, note: `added ${user.login}` });
      return r.seats;
    });
  }
  findLogin(org, login) { return this.c.users.findOne({ org, login, deletedAt: null }, { collation: CI, projection: { profile: 0 } }); }
  findEmail(org, address) { return this.c.users.find({ org, 'emails.address': address }, { collation: CI, projection: { 'emails.$': 1, login: 1 } }).toArray(); }
  rename(at, user, login) { return this.c.users.findOneAndUpdate({ _id: user, deletedAt: null }, [{ $set: { former: { $slice: [{ $concatArrays: [[{ login: '$login', until: at }], { $ifNull: ['$former', []] }] }, 5] }, login } }], { returnDocument: 'after', projection: { login: 1, former: 1 } }); }
  removeUser(at, user) {
    return this.all(async o => {
      const u = await this.c.users.findOneAndUpdate({ _id: user, deletedAt: null }, { $set: { deletedAt: at, status: 'suspended', 'emails.$[].verified': false }, $unset: { password: 1, mfa: 1 } }, { ...o, projection: { org: 1, login: 1 } });
      if (!u) throw new Refused('gone already');
      await this.c.orgs.updateOne({ _id: u.org }, { $inc: { 'seats.used': -1 } }, o);
      const s = await this.c.sessions.updateMany({ user, state: 'open' }, { $set: { state: 'closed', closedAt: at, why: 'removed' } }, o);
      const m = await this.c.members.deleteMany({ user }, o), b = await this.c.bindings.deleteMany({ org: u.org, subject: user }, o);
      await this.note(o, u.org, 'user.remove', at, { who: { user }, note: `removed ${u.login}`, counts: [s.modifiedCount, m.deletedCount, b.deletedCount] });
      return [s.modifiedCount, m.deletedCount, b.deletedCount];
    });
  }
  addEmail(user, address, verified) { return this.c.users.updateOne({ _id: user, 'emails.address': { $ne: address } }, { $push: { emails: { $each: [{ address, verified }], $sort: { verified: -1, address: 1 }, $slice: 4 } } }, { collation: CI }); }
  verifyEmail(user, address) { return this.c.users.updateOne({ _id: user }, { $set: { 'emails.$[e].verified': true } }, { arrayFilters: [{ 'e.address': address }], collation: CI }); }
  addMfa(user, m) { return this.c.users.updateOne({ _id: user }, { $push: { mfa: m } }); }
  /** A security key counts up: a number that is not larger means that it was copied. */
  useKey(user, credential, counter) { return this.c.users.findOneAndUpdate({ _id: user, mfa: { $elemMatch: { credential, counter: { $lt: counter } } } }, { $max: { 'mfa.$.counter': counter } }, { returnDocument: 'after', projection: { mfa: 1, _id: 0 } }); }
  setProfile(user, patch) { return this.c.users.updateOne({ _id: user }, Object.fromEntries(Object.entries({ $set: Object.fromEntries(Object.entries(patch).filter(([, v]) => v !== null).map(([k, v]) => [`profile.${k}`, v])), $unset: Object.fromEntries(Object.entries(patch).filter(([, v]) => v === null).map(([k]) => [`profile.${k}`, 1])) }).filter(([, v]) => Object.keys(v).length))); }
  invite(at, org, email, by) { return this.c.invites.findOneAndUpdate({ org, email }, { $setOnInsert: { by, first: at }, $set: { expiresAt: new Date(+at + 7 * DAY) }, $inc: { sent: 1 } }, { upsert: true, collation: CI, returnDocument: 'after', projection: { _id: 0 } }); }

  // ---- signing in
  /** A bucket of tokens for each key that fills up with time. */
  limit(at, key, size, perMinute) {
    const now = { $ifNull: ['$left', size] }, full = { $min: [size, { $add: [now, { $multiply: [{ $divide: [{ $subtract: [at, { $ifNull: ['$at', at] }] }, MIN] }, perMinute] }] }] };
    return this.c.limits.findOneAndUpdate({ _id: key }, [{ $set: { left: full, at } }, { $set: { ok: { $gte: ['$left', 1] }, left: { $cond: [{ $gte: ['$left', 1] }, { $subtract: ['$left', 1] }, '$left'] }, until: new Date(+at + HOUR) } }], { upsert: true, returnDocument: 'after' });
  }
  /** The other way: the times of the last tries. */
  async window(at, key, max, ms) {
    const r = await this.c.windows.findOneAndUpdate({ _id: key }, [{ $set: { hits: { $filter: { input: { $ifNull: ['$hits', []] }, cond: { $gt: ['$$this', new Date(+at - ms)] } } } } }, { $set: { ok: { $lt: [{ $size: '$hits' }, max] }, hits: { $cond: [{ $lt: [{ $size: '$hits' }, max] }, { $concatArrays: ['$hits', [at]] }, '$hits'] } } }], { upsert: true, returnDocument: 'after' });
    return r.ok;
  }
  async login(at, { org, login, password, ip, device, session, token }) {
    const l = await this.limit(at, `ip:${ip}`, 6, 4);
    if (!l.ok) throw new Refused('slow down');
    const u = await this.findLogin(org, login);
    if (!u) throw new Refused('unknown');
    if (u.lockedUntil > at) throw new Refused('locked');
    if (u.password !== sha(password)) {
      const a = await this.c.users.findOneAndUpdate({ _id: u._id }, [{ $set: { failed: { count: { $cond: [{ $gt: ['$failed.last', new Date(+at - HOUR)] }, { $add: ['$failed.count', 1] }, 1] }, last: at, ips: { $setUnion: [{ $ifNull: ['$failed.ips', []] }, [ip]] } } } },
        { $set: { lockedUntil: { $cond: [{ $gte: ['$failed.count', 4] }, { $dateAdd: { startDate: at, unit: 'minute', amount: { $pow: [2, { $min: ['$failed.count', 10] }] } } }, '$$REMOVE'] } } }], { returnDocument: 'after', projection: { failed: 1, lockedUntil: 1, _id: 0 } });
      throw Object.assign(new Refused('wrong password'), { errInfo: a });
    }
    if (u.status !== 'active') throw new Refused(u.status);
    return this.all(async o => {
      const old = await this.c.sessions.findOneAndUpdate({ user: u._id, 'device.id': device.id, state: 'open' }, { $set: { state: 'closed', closedAt: at, why: 'signed in again' } }, { ...o, projection: { family: 1 } });
      if (old) await this.c.tokens.updateMany({ family: old.family, state: { $ne: 'used' } }, { $set: { state: 'revoked' } }, o);
      await this.c.sessions.insertOne({ _id: session, family: session, user: u._id, org, device, ip, state: 'open', createdAt: at, lastSeen: at, expiresAt: new Date(+at + 30 * DAY), seen: [] }, o);
      await this.c.tokens.insertOne({ _id: sha(token), family: session, gen: 0, state: 'fresh', issuedAt: at, expiresAt: new Date(+at + DAY) }, o);
      await this.c.users.updateOne({ _id: u._id }, { $set: { lastLogin: at, failed: { count: 0 } }, $unset: { lockedUntil: '' }, $inc: { logins: 1 } }, o);
      const extra = await this.c.sessions.find({ user: u._id, state: 'open' }, o).sort({ lastSeen: -1, _id: 1 }).skip(3).project({ _id: 1 }).toArray();
      if (extra.length) await this.c.sessions.updateMany({ _id: { $in: extra.map(x => x._id) } }, { $set: { state: 'closed', closedAt: at, why: 'too many' } }, o);
      await this.note(o, org, 'login', at, { who: { user: u._id, ip }, note: `${u.login} on ${device.name}` });
      return { user: u._id, replaced: !!old, closed: extra.length };
    });
  }
  /** Each refresh token works once. A second use means that somebody copied it, and ends the whole family. */
  async refresh(at, token, next) {
    const r = await this.all(async o => {
      const t = await this.c.tokens.findOneAndUpdate({ _id: sha(token), state: 'fresh', expiresAt: { $gt: at } }, { $set: { state: 'used', usedAt: at, by: sha(next) } }, o);
      if (t) {
        const s = await this.c.sessions.findOneAndUpdate({ _id: t.family, state: 'open' }, { $set: { lastSeen: at }, $push: { seen: { $each: [at], $slice: -5 } }, $inc: { refreshes: 1 } }, { ...o, returnDocument: 'after' });
        if (!s) throw new Refused('session closed');
        await this.c.tokens.insertOne({ _id: sha(next), family: t.family, gen: t.gen + 1, state: 'fresh', issuedAt: at, expiresAt: new Date(+at + DAY) }, o);
        return { ok: true, gen: t.gen + 1, refreshes: s.refreshes };
      }
      const old = await this.c.tokens.findOne({ _id: sha(token) }, o);
      if (!old) return { why: 'unknown' };
      if (old.state === 'used') {
        const n = await this.c.tokens.updateMany({ family: old.family, state: 'fresh' }, { $set: { state: 'revoked', revokedAt: at } }, o);
        const s = await this.c.sessions.findOneAndUpdate({ _id: old.family }, [{ $set: { why: { $cond: [{ $eq: ['$state', 'open'] }, 'token used twice', '$why'] }, state: 'closed', closedAt: { $ifNull: ['$closedAt', at] } } }], { ...o, returnDocument: 'after' });
        if (n.modifiedCount) await this.note(o, s.org, 'token.reuse', at, { who: { user: s.user, ip: s.ip }, note: `token ${old.gen} used twice` });
        return { why: 'reused', revoked: n.modifiedCount };
      }
      return { why: old.state === 'fresh' ? 'expired' : old.state };
    });
    if (!r.ok) throw Object.assign(new Refused(r.why), { errInfo: r });
    return r;
  }
  logout(at, session) { return this.all(async o => { const s = await this.c.sessions.findOneAndUpdate({ _id: session, state: 'open' }, { $set: { state: 'closed', closedAt: at, why: 'signed out' } }, o); if (!s) throw new Refused('not open'); const t = await this.c.tokens.updateMany({ family: s.family, state: 'fresh' }, { $set: { state: 'revoked', revokedAt: at } }, o); await this.note(o, s.org, 'logout', at, { who: { user: s.user } }); return t.modifiedCount; }); }
  logoutAll(at, user, but) { return this.c.sessions.updateMany({ user, state: 'open', _id: { $ne: but } }, [{ $set: { state: 'closed', closedAt: at, why: { $concat: ['everywhere: ', '$device.name'] }, lasted: { $dateDiff: { startDate: '$createdAt', endDate: at, unit: 'minute' } } } }]); }
  rotateKey(at, id) { return this.all(async o => { const old = await this.c.signing.findOneAndUpdate({ state: 'current' }, { $set: { state: 'verify', until: new Date(+at + 2 * DAY) } }, o); await this.c.signing.insertOne({ _id: id, state: 'current', from: at }, o); const gone = await this.c.signing.deleteMany({ state: 'verify', until: { $lte: at } }, o); return { old: old?._id, gone: gone.deletedCount }; }); }

  // ---- groups, roles and who may do what
  addGroup(g) { return this.c.groups.insertOne(g); }
  /** A group may not end up inside itself. */
  nest(child, parent) {
    return this.all(async o => {
      const [above] = await this.c.groups.aggregate([{ $match: { _id: parent } }, { $graphLookup: { from: 'groups', startWith: '$parents', connectFromField: 'parents', connectToField: '_id', as: 'above' } }, { $project: { ids: { $concatArrays: [['$_id'], '$above._id'] }, org: 1 } }], o).toArray();
      if (!above) throw new Refused('no such group');
      if (above.ids.some(i => String(i) === String(child))) throw new Refused('circle');
      const r = await this.c.groups.updateOne({ _id: child, org: above.org }, { $addToSet: { parents: parent } }, o);
      if (!r.matchedCount) throw new Refused('other org');
      return r.modifiedCount;
    });
  }
  unnest(child, parent) { return this.c.groups.updateOne({ _id: child }, { $pull: { parents: parent } }); }
  join(at, user, group, until) { return this.c.members.updateOne({ user, group }, { $set: { ...(until && { until }) }, $setOnInsert: { since: at }, ...(!until && { $unset: { until: 1 } }) }, { upsert: true }); }
  leave(user, group) { return this.c.members.deleteOne({ user, group }); }
  putRole(role) { return this.c.roles.replaceOne({ org: role.org, name: role.name }, role, { upsert: true, collation: CI }); }
  bind(at, b) { return this.c.bindings.insertOne({ ...b, at }); }
  unbind(f) { return this.c.bindings.findOneAndDelete(f, { projection: { _id: 0, role: 1, scope: 1 }, sort: { role: 1, scope: 1, subject: 1 } }); }
  rules(at, user) {
    return [{ $match: { _id: user, deletedAt: null } },
      { $lookup: { from: 'members', let: { u: '$_id' }, pipeline: [{ $match: { $expr: { $and: [{ $eq: ['$user', '$$u'] }, { $or: [{ $lte: ['$until', null] }, { $gt: ['$until', at] }] }] } } }], as: 'm' } },
      { $graphLookup: { from: 'groups', startWith: '$m.group', connectFromField: 'parents', connectToField: '_id', as: 'g', depthField: 'depth', maxDepth: 12 } },
      { $lookup: { from: 'bindings', let: { all: { $concatArrays: [['$_id'], '$g._id'] }, org: '$org' }, pipeline: [{ $match: { $expr: { $and: [{ $eq: ['$org', '$$org'] }, { $in: ['$subject', '$$all'] }] } } }, { $lookup: { from: 'roles', localField: 'role', foreignField: '_id', as: 'r' } }, { $unwind: '$r' }, { $unwind: { path: '$r.rules', includeArrayIndex: 'i' } }, { $project: { _id: 0, scope: 1, role: '$r.name', rule: '$r.rules', i: 1 } }], as: 'rules' } }];
  }
  async may(at, user, action, path) {
    const matches = (value, pattern) => ({ $regexMatch: { input: value, regex: { $concat: ['^', { $replaceAll: { input: { $replaceAll: { input: pattern, find: '/', replacement: '\\/' } }, find: '*', replacement: '.*' } }, { $literal: '$' }] } } });
    const [r] = await this.c.users.aggregate([...this.rules(at, user), { $set: { hit: { $filter: { input: '$rules', as: 'x', cond: { $and: [matches(action, '$$x.rule.action'), matches(path, { $concat: ['$$x.scope', '$$x.rule.on'] })] } } } } },
      { $project: { _id: 0, groups: { $size: '$g' }, deepest: { $max: '$g.depth' }, hits: { $size: '$hit' }, by: { $setUnion: '$hit.role' }, ok: { $and: [{ $in: ['allow', '$hit.rule.effect'] }, { $not: { $in: ['deny', '$hit.rule.effect'] } }] } } }]).toArray();
    return r ?? { ok: false };
  }
  whoMay(org, action) {
    return this.c.roles.aggregate([{ $match: { org, rules: { $elemMatch: { effect: 'allow', action: { $in: [action, '*'] } } } } }, { $lookup: { from: 'bindings', localField: '_id', foreignField: 'role', as: 'b' } }, { $unwind: '$b' },
      { $graphLookup: { from: 'groups', startWith: '$b.subject', connectFromField: '_id', connectToField: 'parents', as: 'below' } }, { $lookup: { from: 'members', let: { g: { $concatArrays: [['$b.subject'], '$below._id'] } }, pipeline: [{ $match: { $expr: { $in: ['$group', '$$g'] } } }, { $project: { user: 1, _id: 0 } }], as: 'm' } },
      { $project: { role: '$name', who: { $setUnion: ['$m.user', { $cond: [{ $eq: [{ $size: '$below' }, 0] }, ['$b.subject'], []] }] } } }, { $unwind: '$who' }, { $group: { _id: '$who', roles: { $addToSet: '$role' } } }, { $lookup: { from: 'users', localField: '_id', foreignField: '_id', as: 'u', pipeline: [{ $project: { login: 1, status: 1, _id: 0 } }] } }, { $match: { 'u.status': 'active' } }, { $set: { roles: { $sortArray: { input: '$roles', sortBy: 1 } } } }, { $sort: { _id: 1 } }]).toArray();
  }

  // ---- what administrators look at
  reports(at) {
    const day = d => new Date(+at - d * DAY), A = (c, p, o) => () => this.c[c].aggregate(p, o).toArray();
    return {
      active: A('sessions', [{ $match: { state: 'open', expiresAt: { $gt: at } } }, { $group: { _id: { org: '$org', os: '$device.os' }, n: { $sum: 1 }, users: { $addToSet: '$user' }, last: { $max: '$lastSeen' } } }, { $set: { users: { $size: '$users' } } }, { $sort: { _id: 1 } }]),
      reuse: A('audit', [{ $match: { kind: 'token.reuse' } }, { $setWindowFields: { partitionBy: '$org', sortBy: { at: 1 }, output: { n: { $sum: 1, window: { range: [-6, 0], unit: 'hour' } }, gap: { $shift: { output: '$at', by: -1 } } } } }, { $project: { org: 1, n: 1, gap: { $dateDiff: { startDate: '$gap', endDate: '$at', unit: 'minute' } } } }, { $sort: { _id: 1 } }]),
      chain: A('audit', [{ $setWindowFields: { partitionBy: '$org', sortBy: { seq: 1 }, output: { before: { $shift: { output: '$hash', by: -1, default: '0' } }, nr: { $documentNumber: {} } } } }, { $match: { $expr: { $or: [{ $ne: ['$before', '$prev'] }, { $ne: ['$nr', { $toLong: '$seq' }] }] } } }, { $project: { seq: 1 } }]),
      logins: A('audit', [{ $match: { kind: 'login', at: { $gte: day(3) } } }, { $group: { _id: { $dateTrunc: { date: '$at', unit: 'hour', binSize: 6, timezone: 'America/New_York' } }, n: { $count: {} }, ips: { $addToSet: '$who.ip' } } }, { $set: { ips: { $size: '$ips' } } }, { $densify: { field: '_id', range: { step: 6, unit: 'hour', bounds: 'full' } } }, { $fill: { output: { n: { value: 0 }, ips: { method: 'locf' } }, sortBy: { _id: 1 } } }]),
      impossible: A('audit', [{ $match: { kind: 'login' } }, { $setWindowFields: { partitionBy: '$who.user', sortBy: { at: 1, seq: 1 }, output: { ip: { $shift: { output: '$who.ip', by: -1 } }, was: { $shift: { output: '$at', by: -1 } } } } }, { $match: { $expr: { $and: [{ $ne: ['$ip', '$who.ip'] }, { $lt: [{ $subtract: ['$at', '$was'] }, HOUR] }, { $gt: ['$was', null] }] } } }, { $project: { ip: 1, now: '$who.ip', ms: { $subtract: ['$at', '$was'] } } }, { $sort: { _id: 1 } }]),
      people: () => this.c.people.find({ $or: [{ login: /^a/i }, { mfa: { $gt: 0 } }] }).sort({ org: 1, login: 1, _id: 1 }).limit(40).toArray(),
      locked: () => this.c.users.find({ lockedUntil: { $gt: at } }).project({ failed: 1, lockedUntil: 1 }).sort({ _id: 1 }).toArray(),
      search: () => this.c.audit.find({ $text: { $search: '"used twice" token -logout' } }, { projection: { score: { $meta: 'textScore' }, note: 1 } }).sort({ score: { $meta: 'textScore' }, _id: 1 }).limit(20).toArray(),
      dormant: A('users', [{ $match: { deletedAt: null, $or: [{ lastLogin: null }, { lastLogin: { $lt: day(1) } }] } }, { $lookup: { from: 'sessions', localField: '_id', foreignField: 'user', pipeline: [{ $match: { state: 'open' } }, { $count: 'n' }], as: 's' } }, { $project: { login: 1, open: { $ifNull: [{ $first: '$s.n' }, 0] }, days: { $dateDiff: { startDate: '$lastLogin', endDate: at, unit: 'day' } } } }, { $sort: { _id: 1 } }]),
      families: A('tokens', [{ $sort: { family: 1, gen: 1 } }, { $group: { _id: '$family', states: { $push: '$state' }, gens: { $push: '$gen' }, life: { $avg: { $subtract: ['$usedAt', '$issuedAt'] } } } }, { $match: { $expr: { $or: [{ $gt: [{ $size: { $filter: { input: '$states', cond: { $eq: ['$$this', 'fresh'] } } } }, 1] }, { $ne: ['$gens', { $range: [0, { $size: '$gens' }] }] }] } } }]),
      domains: A('users', [{ $match: { deletedAt: null } }, { $unwind: '$emails' }, { $group: { _id: { $toLower: { $arrayElemAt: [{ $split: ['$emails.address', '@'] }, 1] } }, n: { $sum: 1 }, verified: { $sum: { $toInt: '$emails.verified' } } } }, { $sortByCount: '$n' }, { $sort: { _id: 1 } }]),
      profiles: () => this.c.users.find({ 'profile.team': { $exists: true }, 'profile.level': { $gte: 2 } }).project({ profile: 1 }).sort({ _id: 1 }).toArray(),
      facets: A('users', [{ $facet: { status: [{ $sortByCount: '$status' }, { $sort: { _id: 1 } }], logins: [{ $bucket: { groupBy: { $ifNull: ['$logins', 0] }, boundaries: [0, 1, 3, 10], default: 'many', output: { n: { $sum: 1 }, who: { $top: { output: '$login', sortBy: { lastLogin: -1, _id: 1 } } } } } }], mfa: [{ $unwind: '$mfa' }, { $group: { _id: '$mfa.kind', n: { $sum: 1 } } }, { $sort: { _id: 1 } }] } }]),
      rights: A('groups', [{ $graphLookup: { from: 'groups', startWith: '$parents', connectFromField: 'parents', connectToField: '_id', as: 'up', depthField: 'd', restrictSearchWithMatch: { retired: { $ne: true } } } }, { $project: { name: 1, up: { $map: { input: { $sortArray: { input: '$up', sortBy: { d: 1, _id: 1 } } }, in: { $concat: ['$$this.name', ':', { $toString: '$$this.d' }] } } } } }, { $sort: { _id: 1 } }]),
      groups: () => this.c.groups.find({}, { collation: { locale: 'de', strength: 1 } }).sort({ name: 1, _id: 1 }).project({ name: 1 }).toArray(),
    };
  }
}
