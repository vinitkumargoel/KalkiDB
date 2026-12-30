// Customers and carts through Mongoose and MikroORM, and the driver's extras.
import { MongoClient, GridFSBucket, BSON } from "mongodb";
import { Readable } from "node:stream";
import mongoose, { Schema } from "mongoose";
import { MikroORM, EntitySchema, LockMode } from "@mikro-orm/mongodb";
const T0 = Date.UTC(2026, 0, 1), oid = (i) => new ObjectId(i.toString(16).padStart(24, "0"));

const { ObjectId } = mongoose.mongo;
export default async function run(uri, show8) {
  // Mongoose and MikroORM bring an older version of the driver, whose values the newest one refuses
  const show = (name, f) => show8(name, async () => { const r = (await f()) ?? null; try { BSON.EJSON.stringify(r); return r; } catch { return BSON.EJSON.parse(mongoose.mongo.BSON.EJSON.stringify(r, { relaxed: false }), { relaxed: false }); } });
  // ---- Mongoose ----
  const m = await mongoose.createConnection(uri, { dbName: "food_node", autoIndex: false }).asPromise();
  await m.dropDatabase();
  const line = new Schema({ item: Number, qty: { type: Number, min: 1 }, price: Schema.Types.Decimal128, opts: [{ type: Map, of: String }] }, { _id: false });
  const cart = new Schema({ _id: Number, owner: { type: Schema.Types.ObjectId, ref: "Customer" }, lines: [line], state: { type: String, enum: ["open", "paid"], default: "open" }, points: BigInt, ratio: Schema.Types.Double, small: Schema.Types.Int32, key: Schema.Types.UUID, meta: Schema.Types.Mixed, coupon: { code: String, off: Number } }, { timestamps: true, optimisticConcurrency: true, minimize: false, discriminatorKey: "kind" });
  cart.index({ "lines.item": 1, createdAt: -1 }); cart.index({ "coupon.code": 1 }, { unique: true, partialFilterExpression: { "coupon.code": { $type: "string" } } });
  cart.virtual("count").get(function () { return this.lines.reduce((a, l) => a + l.qty, 0); });
  const customer = new Schema({ name: { type: String, trim: true, lowercase: true }, email: { type: String, unique: true }, at: { type: { type: String, default: "Point" }, coordinates: [Number] }, friends: [{ type: Schema.Types.ObjectId, ref: "Customer" }] });
  customer.index({ at: "2dsphere" }); customer.virtual("carts", { ref: "Cart", localField: "_id", foreignField: "owner", options: { sort: { _id: 1 } } });
  const Customer = m.model("Customer", customer), Cart = m.model("Cart", cart), Group = Cart.discriminator("Group", new Schema({ people: Number }));
  const raw = m.db, clean = (d) => { const o = d?.toObject ? d.toObject({ virtuals: false }) : { ...d }; delete o.createdAt; delete o.updatedAt; return o; };
  await show("mongoose indexes", async () => { await Promise.all([Customer.createIndexes(), Cart.createIndexes()]); return [await Cart.diffIndexes(), await Cart.syncIndexes(), (await Customer.listIndexes()).length]; });
  await show("mongoose insert", async () => {
    await Customer.create(Array.from({ length: 12 }, (_, i) => ({ _id: oid(i + 1), name: ` Asha ${i} `, email: `e${i}@x.in`, at: { coordinates: [77 + i / 50, 12.9] }, friends: [oid(i % 5 + 1), oid(i % 3 + 1)] })));
    await Cart.insertMany(Array.from({ length: 70 }, (_, i) => ({ _id: i, owner: oid(i % 12 + 1), lines: Array.from({ length: i % 4 }, (_, j) => ({ item: (i + j) % 9, qty: j + 1, price: `${j}.50`, opts: [{ size: "L" }] })), points: BigInt(i) * 10000000000n, ratio: i, small: i, key: `00000000-0000-4000-8000-${String(i).padStart(12, "0")}`, meta: { empty: {}, n: null }, coupon: i % 3 ? undefined : { code: `C${i}`, off: 5 }, ...(i % 10 ? {} : { kind: "Group", people: i }) })));
    return [clean(await raw.collection("carts").findOne({ _id: 30 })), await Group.countDocuments(), await Cart.estimatedDocumentCount()];
  });
  await show("mongoose populate", async () => { const c = await Customer.findOne({ email: "e3@x.in" }).populate({ path: "carts", match: { "lines.qty": 2 }, select: "_id lines.item" }).populate("friends", "name"); return [c.name, c.carts.map(clean), c.friends.map((f) => f.name)]; });
  await show("mongoose versions", async () => { const a = await Cart.findById(7), b = await Cart.findById(7); a.lines[0].qty = 9; a.lines.push({ item: 1, qty: 1, price: "3" }); a.lines.pull(a.lines[1]); await a.save(); b.state = "paid"; try { await b.save(); return "saved"; } catch (e) { return [e.name, clean(await Cart.findById(7).lean())]; } });
  await show("mongoose updates", async () => [
    (await Cart.updateMany({ "lines.item": { $in: [2, 3] } }, { $inc: { "lines.$[l].qty": 1 }, state: "paid" }, { arrayFilters: [{ "l.item": { $gte: 2 } }] })).modifiedCount,
    clean(await Cart.findOneAndUpdate({ _id: 500 }, { $setOnInsert: { ratio: 1.5 }, $push: { lines: { $each: [{ item: 4, qty: 2 }], $position: 0 } } }, { upsert: true, new: true, lean: true, setDefaultsOnInsert: true })),
    (await Cart.updateOne({ _id: 8 }, [{ $set: { coupon: { code: { $concat: ["P", { $toString: "$_id" }] } }, small: { $size: "$lines" } } }], { updatePipeline: true })).modifiedCount, clean(await Cart.findById(8).lean())]);
  await show("mongoose bulk save", async () => { const cs = await Cart.find({ _id: { $lt: 5 } }).sort("_id"); cs.forEach((c) => { c.small = 77; }); cs[2].coupon = { code: "C3" }; try { await Cart.bulkSave(cs, { ordered: false }); return "saved"; } catch (e) { return [e.code ?? e.name, await Cart.countDocuments({ small: 77 })]; } });
  await show("mongoose aggregate", () => Cart.aggregate().match({ state: "paid" }).unwind({ path: "$lines", includeArrayIndex: "i" }).group({ _id: "$lines.item", sum: { $sum: { $multiply: ["$lines.price", "$lines.qty"] } }, p: { $max: "$points" }, n: { $sum: { $toInt: "$i" } } }).sort("_id").lookup({ from: "carts", let: { x: "$_id" }, pipeline: [{ $match: { $expr: { $eq: ["$small", "$$x"] } } }, { $project: { ratio: 1 } }], as: "c" }).exec());
  await show("mongoose near, casts", async () => [(await Customer.find({ at: { $near: { $geometry: { type: "Point", coordinates: [77.1, 12.9] }, $maxDistance: 5000 } } }).lean()).map((c) => c.name), (await Cart.find({ points: { $gt: "600000000000" }, ratio: { $lt: 69 } }).sort({ _id: 1 }).lean()).map((c) => c._id)]);
  await show("mongoose transaction", async () => { const doc = await Cart.findById(9); let tries = 0; await m.transaction(async (session) => { tries++; doc.small = 1000; doc.lines.push({ item: 8, qty: 1 }); await doc.save({ session }); if (tries < 3) { const e = new mongoose.mongo.MongoError("again"); e.addErrorLabel("TransientTransactionError"); throw e; } }); return [tries, clean(await Cart.findById(9).lean())]; });
  await show("mongoose cursor", async () => { let n = 0; await Cart.find().sort("_id").cursor({ batchSize: 7 }).eachAsync((d) => { n += d.count; }, { parallel: 4 }); return n; });
  await show("mongoose unique", () => Customer.create({ email: "e1@x.in" }));
  await m.close();

  // ---- MikroORM: identity map, unit of work ----
  const Dish = new EntitySchema({ name: "Dish", collection: "dishes", properties: { _id: { type: "number", primary: true }, name: { type: "string", index: true }, price: { type: "number" }, version: { type: "number", version: true }, tags: { type: "array" }, chef: { kind: "m:1", entity: () => "Chef", nullable: true }, box: { type: "json", nullable: true } } });
  const Chef = new EntitySchema({ name: "Chef", collection: "chefs", properties: { _id: { type: "number", primary: true }, name: { type: "string", unique: true }, dishes: { kind: "1:m", entity: () => "Dish", mappedBy: "chef" } } });
  let orm;
  await show("mikro: start", async () => { orm = await MikroORM.init({ entities: [Dish, Chef], clientUrl: uri, dbName: "food_mikro", ensureIndexes: true, implicitTransactions: true }); await orm.em.getConnection().getDb().dropDatabase(); await orm.schema.create(); return (await orm.em.getConnection().getDb().listCollections().toArray()).map((c) => c.name).sort(); });
  if (orm) {
    await show("mikro: flush", async () => { const em = orm.em.fork(); for (let i = 0; i < 4; i++) em.create("Chef", { _id: i, name: `chef ${i}` }); for (let i = 0; i < 30; i++) em.create("Dish", { _id: i, name: `dish ${i % 7}`, price: i / 4, tags: ["a", "b"].slice(i % 3), chef: i % 5 < 4 ? em.getReference("Chef", i % 5) : null, box: { w: i, d: { e: [] } } }); await em.flush(); return orm.em.getConnection().getDb().collection("dishes").findOne({ _id: 6 }); });
    await show("mikro: find", async () => { const em = orm.em.fork(); const [r, n] = await em.findAndCount("Dish", { price: { $gt: 2 }, $or: [{ tags: "b" }, { name: /3$/ }], chef: { $ne: null } }, { orderBy: { price: "desc" }, limit: 4, offset: 1, populate: ["chef"] }); return [n, r.map((d) => [d._id, d.chef.name])]; });
    await show("mikro: change many", async () => { const em = orm.em.fork(); const ds = await em.find("Dish", { _id: { $lt: 6 } }); for (const d of ds) { d.price += 1; d.tags = [...d.tags, "new"]; } em.remove(ds.find((d) => d._id === 3)); await em.flush(); return orm.em.getConnection().getDb().collection("dishes").find({ _id: { $lt: 6 } }).sort({ _id: 1 }).toArray(); });
    await show("mikro: optimistic lock", async () => { const a = orm.em.fork(), b = orm.em.fork(); const x = await a.findOne("Dish", 10), y = await b.findOne("Dish", 10); x.price = 1; await a.flush(); y.price = 2; try { await b.flush(); return "saved"; } catch (e) { return e.name; } });
    await show("mikro: transaction undone", async () => { const em = orm.em.fork(); try { await em.transactional(async (t) => { t.create("Chef", { _id: 50, name: "new" }); await t.flush(); t.create("Chef", { _id: 51, name: "chef 1" }); }); return "saved"; } catch (e) { return [e.code ?? e.name, await orm.em.fork().count("Chef", { _id: { $gte: 50 } })]; } });
    await show("mikro: upsert", async () => { const em = orm.em.fork(); await em.upsertMany("Chef", [{ _id: 1, name: "chef one" }, { _id: 60, name: "sixty" }]); return orm.em.getConnection().getDb().collection("chefs").find().sort({ _id: 1 }).toArray(); });
    await orm.close();
  }

  // ---- the driver ----
  const client = await MongoClient.connect(uri), db = client.db("food_node");
  await show("driver: GridFS in a transaction", async () => { await client.withSession((session) => session.withTransaction(async () => { const b = new GridFSBucket(db, { bucketName: "t", chunkSizeBytes: 100 }); await db.collection("x").insertOne({ _id: 1 }, { session }); return b; })); const b = new GridFSBucket(db, { chunkSizeBytes: 100 }); const u = b.openUploadStreamWithId(1, "a", { metadata: { k: 1 } }); await new Promise((ok, no) => Readable.from([Buffer.alloc(950, 1), Buffer.alloc(77, 2)]).pipe(u).on("finish", ok).on("error", no)); let n = 0; for await (const p of b.openDownloadStream(1, { start: 440, end: 1000 })) n += p.length; return [n, await db.collection("fs.files").findOne({}, { projection: { uploadDate: 0 } })]; });
  await show("driver: explicit resource and abort signal", async () => { const c = new AbortController(); setTimeout(() => c.abort(), 100); try { await db.collection("carts").find({ $where: "sleep(30) || true" }, { signal: c.signal }).toArray(); return "done"; } catch (e) { return [e.name === "AbortError" || e.message, await db.collection("carts").countDocuments({ state: "paid" })]; } });
  await show("driver: 200 at once on 5 connections", async () => { const k = await MongoClient.connect(uri + "&maxPoolSize=5&maxConnecting=2&compressors=zstd,snappy"); const r = await Promise.all(Array.from({ length: 200 }, (_, i) => k.db("food_node").collection("carts").findOneAndUpdate({ _id: i % 3 }, { $inc: { hits: 1 } }, { returnDocument: "after", projection: { hits: 1 } }))); await k.close(); return [0, 1, 2].map((i) => Math.max(...r.filter((d) => d._id === i).map((d) => d.hits))); });
  await show("driver: raw BSON", async () => (await db.collection("carts").find({ _id: { $in: [2, 4] } }, { raw: true, sort: { _id: 1 }, projection: { createdAt: 0, updatedAt: 0 } }).toArray()).map((b) => BSON.calculateObjectSize(b)));
  await client.close();
}
