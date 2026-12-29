// A small shop's orders. GET /orders lists the newest, POST /orders adds one, GET /time measures the way to the database.
import { connect, NetworkError } from "@kalkidb/http";

const database = (env) => connect(env.KALKIDB_URL, env.KALKIDB_KEY, {
  headers: env.ACCESS_ID ? { "CF-Access-Client-Id": env.ACCESS_ID, "CF-Access-Client-Secret": env.ACCESS_SECRET } : {},
}).db("shop");

export default {
  async fetch(request, env) {
    const { pathname } = new URL(request.url);
    const orders = database(env).collection("orders");
    try {
      if (pathname === "/orders" && request.method === "POST") {
        // take what you expect, never the whole body: it comes from outside
        const { item, amount } = await request.json();
        if (typeof item !== "string" || !Number.isInteger(amount) || amount < 1) return Response.json({ error: "item and amount are needed" }, { status: 400 });
        const { insertedId } = await orders.insertOne({ item, amount, at: new Date() });
        return Response.json({ id: insertedId }, { status: 201 });
      }
      if (pathname === "/orders") return Response.json(await orders.find().sort({ at: -1 }).limit(20).toArray());
      if (pathname === "/time") {
        const times = [];
        for (let i = 0; i < 10; i++) {
          const start = Date.now();
          await orders.findOne();
          times.push(Date.now() - start);
        }
        return Response.json({ milliseconds: times });
      }
      return new Response("Not found", { status: 404 });
    } catch (e) {
      console.error(e);
      return Response.json({ error: e instanceof NetworkError ? "the database can't be reached" : "something went wrong" }, { status: 500 });
    }
  },
};
