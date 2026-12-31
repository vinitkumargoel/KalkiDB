// The same query from each platform, for the homepage and /serverless. The guide has them in full, as pages of their own.
// `mark`: the lines that reach the database.
export const examples = [
  {
    id: "workers", name: "Cloudflare Workers", lang: "js", label: "src/index.js", mark: [5, 6, 7],
    code: `import { connect } from "@kalkidb/http";

export default {
  async fetch(request, env) {
    const orders = connect(env.KALKIDB_URL, env.KALKIDB_KEY)
      .db("shop").collection("orders");
    const newest = await orders.find().limit(20).toArray();
    return Response.json(newest);
  },
};`,
  },
  {
    id: "vercel", name: "Vercel", lang: "js", label: "app/api/orders/route.js", mark: [5, 6, 7],
    code: `import { connect } from "@kalkidb/http";

export async function GET() {
  const { KALKIDB_URL, KALKIDB_KEY } = process.env;
  const orders = connect(KALKIDB_URL, KALKIDB_KEY)
    .db("shop").collection("orders");
  const newest = await orders.find().limit(20).toArray();
  return Response.json(newest);
}`,
  },
  {
    id: "amplify", name: "AWS Amplify", lang: "ts", label: "amplify/functions/orders/handler.ts", mark: [5, 6, 7],
    code: `import { env } from "$amplify/env/orders";
import { connect } from "@kalkidb/http";

export const handler = async () => {
  const orders = connect(env.KALKIDB_URL, env.KALKIDB_KEY)
    .db("shop").collection("orders");
  const newest = await orders.find().limit(20).toArray();
  return { statusCode: 200, body: JSON.stringify(newest) };
};`,
  },
  {
    id: "curl", name: "curl", lang: "bash", label: "Terminal", mark: [],
    code: `curl https://db.example.com/v1/command \\
  -H "Authorization: Bearer $KALKIDB_KEY" \\
  -H "Content-Type: application/json" \\
  -d '{"find": "orders", "limit": 20, "$db": "shop"}'`,
  },
] as const;
/** For ui/Tabs. */
export const items = examples.map(({ id, name }) => ({ id, name }));
