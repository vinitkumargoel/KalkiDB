// Models, validation, populate, transactions and change streams with mongoose. usage: node mongoose.mjs <uri>
import mongoose from "mongoose";
const { Schema } = mongoose;
async function check(name, f) {
  let r;
  try { r = await f(); } catch (e) { r = `error ${e.code ?? e.name}`; }
  console.log(`${name}: ${JSON.stringify(r)}`);
}
await mongoose.connect(process.argv[2], { dbName: `drv_mongoose${process.env.VERSION ?? ""}` });
await mongoose.connection.dropDatabase();
const Author = mongoose.model("Author", new Schema({ name: { type: String, required: true, unique: true }, tags: [String] }, { timestamps: true, optimisticConcurrency: true }));
const Book = mongoose.model("Book", new Schema({ title: { type: String, index: true }, author: { type: Schema.Types.ObjectId, ref: "Author" }, pages: Number }));
await check("init", async () => { await Author.init(); await Book.init(); await Author.syncIndexes(); return (await Author.listIndexes()).map((i) => i.name).sort(); });
await check("create", async () => { const a = await Author.create({ name: "Ann", tags: ["x"] }); await Book.create([{ title: "One", author: a, pages: 5 }, { title: "Two", author: a, pages: 7 }]); return (await Book.find().sort("title").populate("author")).map((b) => [b.title, b.author.name]); });
await check("unique", () => Author.create({ name: "Ann" }));
await check("array changes", async () => { const a = await Author.findOne({ name: "Ann" }); a.tags.push("y", "z"); a.tags.pull("x"); await a.save(); return (await Author.findOne().lean()).tags; });
await check("version conflict", async () => { const [a, b] = [await Author.findOne(), await Author.findOne()]; a.name = "A"; b.name = "B"; await a.save(); await b.save(); });
await check("aggregate", () => Book.aggregate([{ $lookup: { from: "authors", localField: "author", foreignField: "_id", as: "w" } }, { $group: { _id: { $first: "$w.name" }, pages: { $sum: "$pages" } } }]));
await check("transaction", async () => { await mongoose.connection.transaction(async (s) => { await Book.create([{ title: "Three" }], { session: s }); await Book.deleteOne({ title: "One" }, { session: s }); }); return (await Book.find().sort("title")).map((b) => b.title); });
await check("failed transaction", async () => { try { await mongoose.connection.transaction(async (s) => { await Book.create([{ title: "Four" }], { session: s }); throw new Error("no"); }); } catch (e) { return [e.message, await Book.countDocuments()]; } });
await check("change stream", async () => { const s = Book.watch(); const got = new Promise((r, no) => { s.once("change", (e) => r([e.operationType, e.fullDocument.title])); s.once("error", no); }); got.catch(() => {}); await new Promise((r) => setTimeout(r, 500)); await Book.create({ title: "Five" }); const r = await got; await s.close(); return r; });
await check("cursor", async () => { let n = 0; for await (const b of Book.find().cursor({ batchSize: 1 })) n++; return n; });
await mongoose.disconnect();
