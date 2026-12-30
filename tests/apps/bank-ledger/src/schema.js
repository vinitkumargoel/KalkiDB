// Collections with validators, and the indexes that hold the bank's rules.
const money = { bsonType: "decimal" };
const validators = {
  customers: { bsonType: "object", required: ["_id", "name", "country", "kyc"], properties: { name: { bsonType: "string", minLength: 1 }, kyc: { enum: ["pending", "verified", "rejected"] } } },
  accounts: {
    bsonType: "object", required: ["_id", "number", "customerId", "currency", "kind", "status", "balance", "held", "overdraft", "seq"],
    properties: {
      currency: { enum: ["INR", "USD", "EUR", "JPY", "KWD"] }, kind: { enum: ["current", "savings", "house"] }, status: { enum: ["active", "frozen", "closed"] },
      balance: money, held: { ...money, minimum: 0 }, overdraft: { ...money, minimum: 0 }, seq: { bsonType: "int", minimum: 0 },
    },
  },
  journals: {
    bsonType: "object", required: ["_id", "type", "at", "lines"],
    properties: { type: { enum: ["deposit", "withdrawal", "transfer", "fx", "payroll", "capture", "interest", "reversal", "fee"] }, lines: { bsonType: "array", minItems: 2, items: { bsonType: "object", required: ["accountId", "amount", "currency"], properties: { amount: money } } } },
  },
};
const indexes = {
  customers: [{ key: { name: 1 }, collation: { locale: "en", strength: 1 }, name: "name_ci" }, { key: { email: 1 }, unique: true, partialFilterExpression: { email: { $exists: true } } }],
  accounts: [{ key: { number: 1 }, unique: true }, { key: { customerId: 1, currency: 1 } }, { key: { balance: -1 }, partialFilterExpression: { status: "active" } }],
  entries: [{ key: { accountId: 1, seq: 1 }, unique: true }, { key: { accountId: 1, at: -1, _id: 1 } }, { key: { journalId: 1 } }, { key: { tags: 1, amount: 1 } }],
  journals: [{ key: { reverses: 1 }, unique: true, partialFilterExpression: { reverses: { $exists: true } } }, { key: { "lines.accountId": 1, at: -1 } }],
  holds: [{ key: { accountId: 1, status: 1 } }, { key: { expiresAt: 1 }, partialFilterExpression: { status: "open" } }],
  outbox: [{ key: { sent: 1, at: 1 } }],
  payments: [{ key: { at: 1 }, expireAfterSeconds: 30 * 86400 * 365 }],
  accruals: [{ key: { accountId: 1, day: 1 }, unique: true }],
  statements: [],
};
export async function createSchema(db) {
  for (const [name, list] of Object.entries(indexes)) {
    await db.createCollection(name, validators[name] ? { validator: { $jsonSchema: validators[name] } } : {});
    if (list.length) await db.collection(name).createIndexes(list);
  }
}
export const COLLECTIONS = Object.keys(indexes);
