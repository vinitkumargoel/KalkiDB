'use strict';
// Schema of a multi-tenant project tracker. Everything is scoped by `org`.
const { Schema, Types } = require('mongoose');

const ROLES = ['owner', 'admin', 'member', 'guest'];
const STATUSES = ['backlog', 'todo', 'in_progress', 'review', 'done', 'cancelled'];
const PRIORITIES = ['low', 'medium', 'high', 'urgent'];
const FIELD_TYPES = ['text', 'number', 'date', 'select', 'multi', 'checkbox', 'money'];
const CI = { locale: 'en', strength: 2 };

module.exports = function defineModels(conn, clock) {
  const timestamps = { currentTime: () => clock.now() };
  const opts = (o = {}) => ({ timestamps, autoIndex: false, autoCreate: false, ...o });

  const orgSchema = new Schema({
    name: { type: String, required: true, trim: true },
    slug: { type: String, required: true },
    plan: { type: String, enum: ['free', 'team', 'enterprise'], default: 'free' },
    limits: { projects: { type: Number, default: 50 }, seats: { type: Number, default: 200 } },
    usage: { projects: { type: Number, default: 0 }, seats: { type: Number, default: 0 }, tasks: { type: Number, default: 0 } },
    settings: { type: Map, of: Schema.Types.Mixed },
  }, opts());
  orgSchema.index({ slug: 1 }, { unique: true, collation: CI });

  const userSchema = new Schema({
    email: { type: String, required: true, lowercase: true },
    name: { type: String, required: true },
    timezone: { type: String, default: 'UTC' },
    skills: [String],
    externalId: String,
  }, opts());
  userSchema.index({ email: 1 }, { unique: true });
  userSchema.index({ externalId: 1 }, { unique: true, sparse: true });
  userSchema.index({ name: 1 }, { collation: { locale: 'de', strength: 1 } });

  const membershipSchema = new Schema({
    org: { type: Schema.Types.ObjectId, ref: 'Org', required: true },
    user: { type: Schema.Types.ObjectId, ref: 'User', required: true },
    role: { type: String, enum: ROLES, required: true },
    state: { type: String, enum: ['active', 'invited', 'removed'], default: 'active' },
    rate: { type: Schema.Types.Decimal128 },
    projects: [{ project: { type: Schema.Types.ObjectId, ref: 'Project' }, role: String, _id: false }],
  }, opts());
  // A user may leave and be invited again; only one live membership.
  membershipSchema.index({ org: 1, user: 1 }, { unique: true, partialFilterExpression: { state: { $in: ['active', 'invited'] } } });
  // One owner per organization.
  membershipSchema.index({ org: 1 }, { unique: true, name: 'one_owner', partialFilterExpression: { role: 'owner', state: 'active' } });
  membershipSchema.index({ user: 1, org: 1 });

  const fieldDefSchema = new Schema({
    key: { type: String, required: true }, label: String,
    type: { type: String, enum: FIELD_TYPES }, options: { type: [String], default: undefined }, required: Boolean,
  }, { _id: false });

  const projectSchema = new Schema({
    org: { type: Schema.Types.ObjectId, ref: 'Org', required: true },
    key: { type: String, required: true, uppercase: true },
    name: { type: String, required: true },
    lead: { type: Schema.Types.ObjectId, ref: 'User' },
    archivedAt: { type: Date, default: null },
    seq: { type: Number, default: 0 },
    fields: [fieldDefSchema],
    columns: [{ _id: false, status: String, wip: Number, tasks: Number }],
    stats: { type: Map, of: Number, default: () => ({}) },
  }, opts());
  projectSchema.index({ org: 1, key: 1 }, { unique: true, partialFilterExpression: { archivedAt: null } });

  const taskSchema = new Schema({
    org: { type: Schema.Types.ObjectId, ref: 'Org', required: true },
    project: { type: Schema.Types.ObjectId, ref: 'Project', required: true },
    ref: { type: String, required: true },
    number: { type: Number, required: true },
    title: { type: String, required: true, maxlength: 300 },
    body: String,
    status: { type: String, enum: STATUSES, default: 'backlog' },
    priority: { type: String, enum: PRIORITIES, default: 'medium' },
    parent: { type: Schema.Types.ObjectId, ref: 'Task', default: null },
    path: [{ type: Schema.Types.ObjectId, ref: 'Task' }],
    rank: { type: Number, default: 0 },
    assignees: [{ type: Schema.Types.ObjectId, ref: 'User' }],
    watchers: [{ type: Schema.Types.ObjectId, ref: 'User' }],
    labels: [String],
    blockedBy: [{ type: Schema.Types.ObjectId, ref: 'Task' }],
    estimate: { type: Number },
    dueAt: Date, startedAt: Date, completedAt: Date,
    sprint: { type: Schema.Types.ObjectId, ref: 'Sprint' },
    custom: { type: Schema.Types.Mixed, default: () => ({}) },
    checklist: [{ text: String, done: { type: Boolean, default: false }, by: { type: Schema.Types.ObjectId, ref: 'User' } }],
    spent: { type: Schema.Types.Decimal128, default: () => Types.Decimal128.fromString('0') },
    externalId: String,
    deletedAt: { type: Date, default: null },
  }, opts({ optimisticConcurrency: true, minimize: false }));
  taskSchema.index({ project: 1, number: 1 }, { unique: true });
  taskSchema.index({ org: 1, externalId: 1 }, { unique: true, partialFilterExpression: { externalId: { $type: 'string' }, deletedAt: null } });
  taskSchema.index({ org: 1, project: 1, status: 1, rank: 1 });
  taskSchema.index({ org: 1, assignees: 1, dueAt: 1 }, { partialFilterExpression: { deletedAt: null } });
  taskSchema.index({ path: 1 });
  taskSchema.index({ blockedBy: 1 });
  taskSchema.index({ org: 1, labels: 1, priority: -1 });
  taskSchema.index({ 'custom.$**': 1 });
  taskSchema.index({ org: 1, title: 'text', body: 'text', labels: 'text' }, { weights: { title: 10, labels: 5, body: 1 }, name: 'task_text' });

  const sprintSchema = new Schema({
    org: { type: Schema.Types.ObjectId, required: true }, project: { type: Schema.Types.ObjectId, required: true },
    name: String, startsAt: Date, endsAt: Date, state: { type: String, enum: ['planned', 'active', 'closed'], default: 'planned' }, capacity: Number,
  }, opts());
  sprintSchema.index({ project: 1 }, { unique: true, name: 'one_active_sprint', partialFilterExpression: { state: 'active' } });

  // Discriminators: one collection, several shapes.
  const activitySchema = new Schema({
    org: { type: Schema.Types.ObjectId, required: true }, task: { type: Schema.Types.ObjectId, ref: 'Task' },
    project: Schema.Types.ObjectId, actor: { type: Schema.Types.ObjectId, ref: 'User' }, at: { type: Date, required: true },
  }, opts({ timestamps: false, discriminatorKey: 'kind' }));
  activitySchema.index({ org: 1, at: -1, _id: -1 });
  activitySchema.index({ task: 1, at: 1 });

  const timeEntrySchema = new Schema({
    org: { type: Schema.Types.ObjectId, required: true }, task: { type: Schema.Types.ObjectId, ref: 'Task', required: true },
    project: Schema.Types.ObjectId, user: { type: Schema.Types.ObjectId, ref: 'User', required: true },
    day: { type: Date, required: true }, minutes: { type: Number, required: true }, billable: Boolean, cost: Schema.Types.Decimal128,
  }, opts());
  timeEntrySchema.index({ org: 1, user: 1, day: 1 });
  timeEntrySchema.index({ task: 1 });

  const m = {
    Org: conn.model('Org', orgSchema), User: conn.model('User', userSchema), Membership: conn.model('Membership', membershipSchema),
    Project: conn.model('Project', projectSchema), Task: conn.model('Task', taskSchema), Sprint: conn.model('Sprint', sprintSchema),
    Activity: conn.model('Activity', activitySchema), TimeEntry: conn.model('TimeEntry', timeEntrySchema),
  };
  m.Comment = m.Activity.discriminator('Comment', new Schema({
    text: String, mentions: [Schema.Types.ObjectId], reactions: { type: Map, of: [Schema.Types.ObjectId] },
  }), 'comment');
  m.Change = m.Activity.discriminator('Change', new Schema({
    op: String, changes: [{ _id: false, field: String, from: Schema.Types.Mixed, to: Schema.Types.Mixed }],
  }), 'change');
  return m;
};

// Checked by the server as well, since imports do not go through the ODM.
module.exports.validators = {
  tasks: {
    validator: {
      $and: [{ $jsonSchema: {
        bsonType: 'object', required: ['org', 'project', 'ref', 'number', 'title', 'status'],
        properties: {
          org: { bsonType: 'objectId' }, project: { bsonType: 'objectId' },
          ref: { bsonType: 'string', pattern: '^[A-Z][A-Z0-9]{1,9}-[0-9]+$' },
          number: { bsonType: ['int', 'long', 'double'], minimum: 1, multipleOf: 1 },
          title: { bsonType: 'string', minLength: 1, maxLength: 300, description: 'a title of 1 to 300 characters' },
          status: { enum: STATUSES }, priority: { enum: PRIORITIES },
          assignees: { bsonType: 'array', maxItems: 10, uniqueItems: true, items: { bsonType: 'objectId' } },
          labels: { bsonType: 'array', maxItems: 20, items: { bsonType: 'string', maxLength: 40 } },
          estimate: { bsonType: ['int', 'long', 'double', 'null'], minimum: 0, maximum: 1000, exclusiveMaximum: true },
          custom: { bsonType: 'object', maxProperties: 30, patternProperties: { '^n_': { bsonType: ['number', 'null'] }, '^d_': { bsonType: ['date', 'null'] } } },
          checklist: { bsonType: 'array', items: { bsonType: 'object', required: ['text', 'done'], properties: { text: { bsonType: 'string' }, done: { bsonType: 'bool' } } } },
        } } },
      { $expr: { $or: [{ $ne: ['$status', 'done'] }, { $eq: [{ $type: '$completedAt' }, 'date'] }] } }],
    }, validationLevel: 'strict', validationAction: 'error',
  },
  timeentries: { validator: { minutes: { $gt: 0, $lte: 1440 }, day: { $type: 'date' } }, validationLevel: 'moderate' },
};
Object.assign(module.exports, { ROLES, STATUSES, PRIORITIES, FIELD_TYPES, CI });
