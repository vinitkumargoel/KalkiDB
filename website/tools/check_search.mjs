// Asks the built search of the guide what people ask, and wants the right page near the top: npm run build && node tools/check_search.mjs
import { readFileSync } from "node:fs";
import { find, prepare } from "../src/guide/find.ts";

const index = prepare(JSON.parse(readFileSync(new URL("../dist/guide/search.json", import.meta.url), "utf8")));
// what is asked, and the page that has to be among the first three
const wanted = {
  backup: "backups", "$lookup": "aggregation", "--tlsMode": "server-options", "presigned": "files", "how do i install it": "install",
  replca: "replica-sets", "transacton": "transactions", mongoose: "node-clients", python: "connect", go: "connect", java: "connect", "c#": "connect", "node.js": "connect", "claude code": "ai-agents", cursor: "ai-agents",
  login: "security", join: "aggregation", rclone: "files", "vector search": "search", docker: "install", shard: "sharding", "forgot password": "recovery",
  "create index": "indexes", "slow queries": "performance", mongodump: "move-from-mongodb", "ttl": "indexes", "watch changes": "change-streams", upgrade: "updating",
};
const faults = [];
for (const [asked, page] of Object.entries(wanted)) {
  const pages = [...new Set(find(index, asked).sections.map((s) => s.href.replace(/^\/guide\/|#.*/g, "")))].slice(0, 3);
  if (!pages.includes(page)) faults.push(`“${asked}” should lead to ${page}, but leads to ${pages.join(", ") || "nothing"}`);
}
if (find(index, "qzxwvkjh").sections.length) faults.push("a word that is nowhere finds something");
console.log(faults.length ? faults.join("\n") : `${Object.keys(wanted).length} searches lead where they should`);
process.exit(faults.length ? 1 : 0);
