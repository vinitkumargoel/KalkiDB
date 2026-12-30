// Collections, validators, indexes and views of the store.
export async function setup(db) {
  await db.dropDatabase();
  await db.createCollection("categories");
  await db.createCollection("products", {
    validator: { $jsonSchema: {
      bsonType: "object", required: ["sku", "name", "category", "price", "variants", "status"],
      properties: {
        sku: { bsonType: "string", pattern: "^[A-Z]{3}-[0-9]{5}$" },
        price: { bsonType: "decimal", minimum: 0 },
        status: { enum: ["active", "draft", "retired"] },
        tags: { bsonType: "array", uniqueItems: true, maxItems: 12, items: { bsonType: "string" } },
        variants: { bsonType: "array", minItems: 1, items: {
          bsonType: "object", required: ["code", "stock", "reserved"],
          properties: { stock: { bsonType: "int", minimum: 0 }, reserved: { bsonType: "int", minimum: 0 } } } },
      } } },
  });
  await db.createCollection("customers", { collation: { locale: "en", strength: 2 } });
  await db.createCollection("orders", { changeStreamPreAndPostImages: { enabled: true } });
  await db.createCollection("carts");
  await db.createCollection("stock_moves");
  await db.createCollection("audit", { capped: true, size: 1 << 20, max: 500 });

  const products = db.collection("products");
  await products.createIndexes([
    { key: { sku: 1 }, name: "sku", unique: true },
    { key: { category: 1, price: 1, _id: 1 }, name: "cat_price" },
    { key: { "attrs.k": 1, "attrs.v": 1 }, name: "attrs" },
    { key: { "variants.code": 1 }, name: "variant_code", unique: true },
    { key: { name: "text", description: "text", tags: "text" }, name: "search", weights: { name: 10, tags: 5, description: 1 } },
    { key: { "rating.avg": -1, "rating.count": -1 }, name: "rating", partialFilterExpression: { status: "active" } },
    { key: { "spec.$**": 1 }, name: "spec_any" },
    { key: { tags: 1, price: -1 }, name: "tags_price" },
  ]);
  await db.collection("categories").createIndex({ path: 1 }, { unique: true });
  await db.collection("customers").createIndexes([
    { key: { email: 1 }, unique: true, name: "email" },
    { key: { "addresses.location": "2dsphere" }, name: "where" },
    { key: { phone: 1 }, name: "phone", unique: true, sparse: true },
  ]);
  await db.collection("carts").createIndexes([
    { key: { customer: 1 }, name: "one_open", unique: true, partialFilterExpression: { state: "open" } },
    { key: { "items.variant": 1 }, name: "items" },
    { key: { touched: 1 }, name: "idle", expireAfterSeconds: 10 * 365 * 86400 },
  ]);
  await db.collection("orders").createIndexes([
    { key: { number: 1 }, unique: true, name: "number" },
    { key: { idempotencyKey: 1 }, unique: true, name: "idem", partialFilterExpression: { idempotencyKey: { $exists: true } } },
    { key: { customer: 1, placedAt: -1 }, name: "history" },
    { key: { status: 1, placedAt: 1 }, name: "queue" },
    { key: { "items.sku": 1 }, name: "item_sku" },
  ]);
  await db.collection("reviews").createIndexes([
    { key: { product: 1, customer: 1 }, unique: true, name: "one_each" },
    { key: { product: 1, stars: -1, at: -1 }, name: "best" },
  ]);
  await db.collection("coupons").createIndex({ code: 1 }, { unique: true, collation: { locale: "en", strength: 2 } });
  await db.createCollection("shop_window", { viewOn: "products", pipeline: [
    { $match: { status: "active" } },
    { $set: { available: { $sum: { $map: { input: "$variants", in: { $subtract: ["$$this.stock", "$$this.reserved"] } } } } } },
    { $project: { sku: 1, name: 1, category: 1, price: 1, available: 1, tags: 1, rating: 1 } },
  ] });
}
