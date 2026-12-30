// The online store. It knows nothing about which database it runs on.
import { Decimal128, Int32 } from "mongodb";
const D = (x) => Decimal128.fromString(String(x));

export class StoreError extends Error {
  constructor(kind, detail) { super(kind); this.kind = kind; this.detail = detail; }
}

export class Store {
  // clock() gives the time and newId() an ObjectId, so that a test can run the same twice.
  constructor(client, dbName, { clock, newId }) {
    this.client = client; this.db = client.db(dbName); this.now = clock; this.newId = newId;
    for (const c of ["products", "categories", "customers", "carts", "orders", "stock_moves", "reviews", "coupons", "counters", "audit"])
      this[c] = this.db.collection(c);
  }

  // ---- catalog
  async browse({ category, attrs = {}, min, max, tags, inStock, sort = "price", page = 0, size = 24 }) {
    const f = { status: "active" };
    if (category) f.category = { $regex: "^" + category + "(/|$)" };
    if (min != null || max != null) f.price = { ...(min != null && { $gte: D(min) }), ...(max != null && { $lte: D(max) }) };
    if (tags) f.tags = { $all: tags };
    if (inStock) f.$expr = { $gt: [{ $sum: { $map: { input: "$variants", in: { $subtract: ["$$this.stock", "$$this.reserved"] } } } }, 0] };
    const pairs = Object.entries(attrs);
    if (pairs.length) f.$and = pairs.map(([k, v]) => ({ attrs: { $elemMatch: { k, v: Array.isArray(v) ? { $in: v } : v } } }));
    const order = { price: { price: 1, _id: 1 }, dear: { price: -1, _id: 1 }, rating: { "rating.avg": -1, "rating.count": -1, _id: 1 }, name: { name: 1, _id: 1 } }[sort];
    const [r] = await this.products.aggregate([
      { $match: f },
      { $facet: {
        items: [{ $sort: order }, { $skip: page * size }, { $limit: size }, { $project: { sku: 1, name: 1, price: 1, rating: 1 } }],
        total: [{ $count: "n" }],
        byCategory: [{ $group: { _id: { $arrayElemAt: [{ $split: ["$category", "/"] }, 0] }, n: { $sum: 1 } } }, { $sort: { _id: 1 } }],
        byAttr: [{ $unwind: "$attrs" }, { $group: { _id: { k: "$attrs.k", v: "$attrs.v" }, n: { $sum: 1 } } }, { $sort: { n: -1, _id: 1 } }, { $limit: 40 }],
        prices: [{ $bucket: { groupBy: "$price", boundaries: [0, 10, 50, 200, 1000].map(D), default: "more", output: { n: { $sum: 1 }, avg: { $avg: "$price" } } } }],
      } },
    ]).toArray();
    return r;
  }
  search(words, size = 20) {
    return this.products.find({ $text: { $search: words }, status: "active" }, { projection: { sku: 1, name: 1, score: { $meta: "textScore" } } })
      .sort({ score: { $meta: "textScore" }, _id: 1 }).limit(size).toArray();
  }
  async productPage(sku) {
    const [p] = await this.products.aggregate([
      { $match: { sku } },
      { $lookup: { from: "reviews", let: { p: "$_id" }, as: "reviews", pipeline: [
        { $match: { $expr: { $eq: ["$product", "$$p"] } } }, { $sort: { stars: -1, at: -1, _id: 1 } }, { $limit: 5 },
        { $lookup: { from: "customers", localField: "customer", foreignField: "_id", as: "who", pipeline: [{ $project: { name: 1, _id: 0 } }] } },
        { $set: { who: { $first: "$who.name" } } }] } },
      { $lookup: { from: "products", let: { c: "$category", id: "$_id", t: "$tags" }, as: "similar", pipeline: [
        { $match: { $expr: { $and: [{ $eq: ["$category", "$$c"] }, { $ne: ["$_id", "$$id"] }] }, status: "active" } },
        { $set: { shared: { $size: { $setIntersection: [{ $ifNull: ["$tags", []] }, { $ifNull: ["$$t", []] }] } } } },
        { $sort: { shared: -1, _id: 1 } }, { $limit: 4 }, { $project: { sku: 1, shared: 1 } }] } },
    ]).toArray();
    return p ?? null;
  }
  categoryTree(root) {
    return this.categories.aggregate([
      { $match: { path: root } },
      { $graphLookup: { from: "categories", startWith: "$_id", connectFromField: "_id", connectToField: "parent", as: "below", depthField: "depth" } },
      { $set: { below: { $sortArray: { input: "$below", sortBy: { path: 1 } } } } },
    ]).toArray();
  }
  // Raises the prices of a category by a percentage and keeps the old price in a history of five.
  reprice(category, percent) {
    return this.products.updateMany({ category, status: { $ne: "retired" } }, [
      { $set: { priceHistory: { $slice: [{ $concatArrays: [[{ at: this.now(), price: "$price" }], { $ifNull: ["$priceHistory", []] }] }, 5] } } },
      { $set: { price: { $round: [{ $multiply: ["$price", D(1 + percent / 100)] }, 2] } } },
    ]);
  }
  async review(product, customer, stars, text) {
    await this.reviews.insertOne({ _id: this.newId(), product, customer, stars, text, at: this.now() });
    await this.reviews.aggregate([
      { $match: { product } },
      { $group: { _id: "$product", avg: { $avg: "$stars" }, count: { $sum: 1 } } },
      { $project: { rating: { avg: { $round: ["$avg", 2] }, count: "$count" } } },
      { $merge: { into: "products", whenMatched: "merge", whenNotMatched: "discard" } },
    ]).toArray();
  }

  // ---- carts
  async addToCart(customer, variant, qty) {
    const p = await this.products.findOne({ "variants.code": variant, status: "active" }, { projection: { sku: 1, price: 1, "variants.$": 1 } });
    if (!p) throw new StoreError("no_such_variant", variant);
    const open = { customer, state: "open" };
    const line = await this.carts.findOneAndUpdate({ ...open, "items.variant": variant },
      { $inc: { "items.$.qty": qty }, $set: { touched: this.now() } }, { returnDocument: "after" });
    if (line) return line;
    return this.carts.findOneAndUpdate(open, {
      $setOnInsert: { _id: this.newId(), created: this.now() }, $set: { touched: this.now() },
      $push: { items: { $each: [{ variant, sku: p.sku, qty, price: p.price }], $sort: { sku: 1, variant: 1 }, $slice: -30 } },
    }, { upsert: true, returnDocument: "after" });
  }
  setQty(customer, variant, qty) {
    return qty > 0
      ? this.carts.updateOne({ customer, state: "open" }, { $set: { "items.$[l].qty": qty } }, { arrayFilters: [{ "l.variant": variant }] })
      : this.carts.updateOne({ customer, state: "open" }, { $pull: { items: { variant } } });
  }
  async total(customer, couponCode) {
    const [t] = await this.carts.aggregate([
      { $match: { customer, state: "open" } }, { $unwind: "$items" },
      { $lookup: { from: "products", localField: "items.variant", foreignField: "variants.code", as: "p" } },
      { $set: { p: { $first: "$p" } } },
      { $group: { _id: "$_id", lines: { $sum: 1 }, units: { $sum: "$items.qty" }, subtotal: { $sum: { $multiply: ["$items.qty", "$p.price"] } },
        changed: { $push: { $cond: [{ $ne: ["$items.price", "$p.price"] }, "$items.variant", "$$REMOVE"] } } } },
    ]).toArray();
    if (!t) return null;
    if (couponCode) {
      const c = await this.coupons.findOne({ code: couponCode, from: { $lte: this.now() }, until: { $gt: this.now() }, $expr: { $lt: ["$used", "$limit"] } },
        { collation: { locale: "en", strength: 2 } });
      if (c) t.coupon = c;
    }
    return t;
  }

  // ---- checkout: stock, coupon, order, cart and moves change together or not at all
  async checkout(customer, { idempotencyKey, coupon, shipTo }) {
    const session = this.client.startSession();
    try {
      return await session.withTransaction(async () => {
        const o = { session };
        const before = await this.orders.findOne({ idempotencyKey }, o);
        if (before) return before;
        const cart = await this.carts.findOne({ customer, state: "open" }, o);
        if (!cart || !cart.items?.length) throw new StoreError("empty_cart");
        const id = this.newId(), at = this.now(), items = [];
        for (const it of cart.items) {
          const p = await this.products.findOneAndUpdate(
            { status: "active", "variants.code": it.variant,
              $expr: { $anyElementTrue: { $map: { input: "$variants", in: { $and: [{ $eq: ["$$this.code", it.variant] },
                { $gte: [{ $subtract: ["$$this.stock", "$$this.reserved"] }, it.qty] }] } } } } },
            { $inc: { "variants.$[v].reserved": it.qty } },
            { ...o, arrayFilters: [{ "v.code": it.variant }], returnDocument: "after" });
          if (!p) throw new StoreError("out_of_stock", it.variant);
          items.push({ sku: p.sku, variant: it.variant, category: p.category, qty: it.qty, price: p.price });
        }
        let discount = 0;
        if (coupon) {
          const c = await this.coupons.findOneAndUpdate({ code: coupon, from: { $lte: at }, until: { $gt: at }, $expr: { $lt: ["$used", "$limit"] }, usedBy: { $ne: customer } },
            { $inc: { used: 1 }, $push: { usedBy: customer } }, { ...o, collation: { locale: "en", strength: 2 } });
          if (!c) throw new StoreError("bad_coupon", coupon);
          discount = c.percent;
        }
        const n = await this.counters.findOneAndUpdate({ _id: "order" }, { $inc: { next: 1 } }, { ...o, upsert: true, returnDocument: "after" });
        await this.orders.insertOne({ _id: id, number: n.next, idempotencyKey, customer, status: "placed", placedAt: at, shipTo, discount, items,
          history: [{ status: "placed", at }] }, o);
        await this.orders.updateOne({ _id: id }, [
          { $set: { subtotal: { $sum: { $map: { input: "$items", in: { $multiply: ["$$this.qty", "$$this.price"] } } } } } },
          { $set: { total: { $round: [{ $multiply: ["$subtotal", { $divide: [{ $subtract: [D(100), "$discount"] }, D(100)] }] }, 2] } } }], o);
        await this.stock_moves.insertMany(items.map((i) => ({ _id: this.newId(), order: id, variant: i.variant, kind: "reserve", qty: i.qty, at })), o);
        await this.carts.updateOne({ _id: cart._id, state: "open" }, { $set: { state: "ordered", order: id }, $unset: { touched: "" } }, o);
        return this.orders.findOne({ _id: id }, o);
      }, { readConcern: { level: "snapshot" }, writeConcern: { w: "majority" } });
    } finally { await session.endSession(); }
  }

  // ---- orders
  static next = { placed: ["paid", "cancelled"], paid: ["packed", "refunded"], packed: ["shipped", "refunded"], shipped: ["delivered"], delivered: ["refunded"] };
  async advance(orderId, to) {
    const from = Object.keys(Store.next).filter((s) => Store.next[s].includes(to));
    const session = this.client.startSession();
    try {
      return await session.withTransaction(async () => {
        const o = { session }, at = this.now();
        const old = await this.orders.findOneAndUpdate({ _id: orderId, status: { $in: from } },
          { $set: { status: to }, $push: { history: { $each: [{ status: to, at }], $position: 0 } } }, { ...o, returnDocument: "before" });
        if (!old) throw new StoreError("bad_transition", to);
        const shipped = old.history.some((h) => h.status === "shipped");
        const change = to === "shipped" ? { stock: -1, reserved: -1, kind: "ship" }
          : (to === "cancelled" || (to === "refunded" && !shipped)) ? { stock: 0, reserved: -1, kind: "release" }
          : to === "refunded" ? { stock: 1, reserved: 0, kind: "return" } : null;
        if (change) {
          await this.products.bulkWrite(old.items.map((i) => ({ updateOne: { filter: { "variants.code": i.variant },
            update: { $inc: { "variants.$.stock": new Int32(change.stock * i.qty), "variants.$.reserved": new Int32(change.reserved * i.qty) } } } })), o);
          await this.stock_moves.insertMany(old.items.map((i) => ({ _id: this.newId(), order: orderId, variant: i.variant, kind: change.kind, qty: i.qty, at })), o);
        }
        return { was: old.status, now: to };
      });
    } finally { await session.endSession(); }
  }
  history(customer, before, size = 10) {
    return this.orders.find({ customer, ...(before && { placedAt: { $lt: before } }) }, { projection: { number: 1, total: 1, status: 1, items: { $slice: 2 } } })
      .sort({ placedAt: -1 }).limit(size).toArray();
  }
}
