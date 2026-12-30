// Collections, validators, indexes and the venue.
import { Decimal128, Long } from "mongodb";
export const DB = "ticketing";
export const D = x => Decimal128.fromString(Number(x).toFixed(2));
const states = (...s) => ({ enum: s });

export async function createSchema(db) {
  const make = (name, properties, required, more = {}) => db.createCollection(name, { validator: { $jsonSchema: { bsonType: "object", required, properties } }, ...more });
  await make("seats", { status: states("available", "held", "sold"), v: { bsonType: ["int", "long"] } }, ["eventId", "section", "status"], { changeStreamPreAndPostImages: { enabled: true } });
  await make("inventory", { available: { bsonType: "int", minimum: 0 }, held: { bsonType: "int", minimum: 0 }, sold: { bsonType: "int", minimum: 0 } }, ["available", "held", "sold", "capacity"]);
  await make("holds", { status: states("active", "converting", "completed", "expired", "released") }, ["eventId", "userId", "status", "expiresAt"]);
  await make("orders", { status: states("pending", "paid", "failed", "refunding", "refunded"), total: { bsonType: "decimal" } }, ["userId", "eventId", "status", "total"]);
  for (const n of ["events", "queue", "counters", "payments", "ledger", "jobs", "tickets", "promos", "mails", "tokens"]) await db.createCollection(n);
  await db.createCollection("audit", { capped: true, size: 4 << 20, max: 5000 });
  await db.collection("seats").createIndexes([{ key: { eventId: 1, section: 1, status: 1, row: 1, num: 1 } }, { key: { orderId: 1 }, partialFilterExpression: { status: "sold" }, name: "sold_by_order" }, { key: { holdId: 1 }, sparse: true }]);
  await db.collection("holds").createIndexes([{ key: { eventId: 1, userId: 1 }, unique: true, partialFilterExpression: { status: "active" }, name: "one_active" }, { key: { status: 1, expiresAt: 1 } }]);
  await db.collection("queue").createIndexes([{ key: { eventId: 1, userId: 1 }, unique: true }, { key: { eventId: 1, state: 1, pos: 1 } }]);
  await db.collection("orders").createIndexes([{ key: { idem: 1 }, unique: true }, { key: { userId: 1, createdAt: -1 } }, { key: { eventId: 1, status: 1, createdAt: 1 } }, { key: { "lines.section": 1, status: 1 } }]);
  await db.collection("payments").createIndexes([{ key: { ref: 1 }, unique: true }, { key: { orderId: 1, kind: 1 } }]);
  await db.collection("ledger").createIndexes([{ key: { orderId: 1, kind: 1, account: 1 }, unique: true }, { key: { account: 1, at: 1 } }]);
  await db.collection("jobs").createIndexes([{ key: { state: 1, priority: -1, runAt: 1, _id: 1 } }, { key: { dedupe: 1 }, unique: true }, { key: { state: 1, lockUntil: 1 } }]);
  await db.collection("tickets").createIndexes([{ key: { seatId: 1 }, unique: true, partialFilterExpression: { valid: true, seatId: { $exists: true } }, name: "one_valid_per_seat" }, { key: { orderId: 1 } }, { key: { "owner.id": 1, valid: 1 } }]);
  await db.collection("tokens").createIndexes([{ key: { expiresAt: 1 }, expireAfterSeconds: 0 }]);
  await db.collection("mails").createIndex({ orderId: 1, kind: 1 }, { unique: true });
}

export const SECTIONS = [["FLOOR", 0, 300, 95.5], ["A", 12, 20, 120], ["B", 15, 20, 79.99], ["VIP", 4, 10, 350.25]];   // code, rows (0: standing), seats a row, price
export const EVENTS = ["rock", "opera", "final"];
export async function createVenue(db, now = new Date()) {
  for (const [i, e] of EVENTS.entries()) {
    await db.collection("events").insertOne({ _id: e, name: `The ${e}`, startsAt: new Date(+now + (i + 1) * 864e5), status: "on_sale", tags: ["live", e], venue: { name: "Arena", loc: { type: "Point", coordinates: [77.2 + i, 28.6] } } });
    await db.collection("counters").insertOne({ _id: `queue:${e}`, n: Long.fromNumber(0) });
    for (const [code, rows, per, price] of SECTIONS) {
      const capacity = rows ? rows * per : per;
      await db.collection("inventory").insertOne({ _id: `${e}:${code}`, eventId: e, section: code, standing: !rows, capacity, available: capacity, held: 0, sold: 0, price: D(price) });
      const seats = [];
      for (let r = 1; r <= rows; r++) for (let n = 1; n <= per; n++) seats.push({ _id: `${e}:${code}:${r}:${n}`, eventId: e, section: code, row: r, num: n, status: "available", v: 0, price: D(price) });
      if (seats.length) await db.collection("seats").insertMany(seats);
    }
    await db.collection("promos").insertOne({ _id: `EARLY-${e}`, eventId: e, percent: 15, max: 25, used: 0, users: [] });
  }
}
