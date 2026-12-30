// Makes driver.js and index.d.ts from those of packages/node, so that both packages have the same classes and types. Run it after a change
// to them; `npm test` says when it was forgotten.
"use strict";
const { readFileSync, writeFileSync } = require("node:fs");
const path = require("node:path");

const read = (name) => readFileSync(path.join(__dirname, name), "utf8");
const swap = (text, from, to) => {
  if (text.split(from).length !== 2) throw Error(`packages/node has changed: there should be one ${JSON.stringify(from)}`);
  return text.replace(from, () => to);
};
/** A part of the text, from the line with these words up to a line that closes it. */
const block = (text, start) => {
  const from = text.indexOf(start);
  const end = text.indexOf("\n}\n", from);
  if (from < 0 || end < 0) throw Error(`packages/node has changed: ${start} is gone`);
  return text.slice(from, end + 3);
};
exports.make = () => {
  let types = read("../node/index.d.ts");
  types = swap(types, "with the parts that make sense without a server.", "with the parts that this package has.");
  types = swap(types, block(types, "export interface MongoClientOptions "), "");
  types = swap(types, block(types, "/** A database in a directory of this machine. */"), read("client.d.ts"));
  types = swap(types, "export { MongoClient as Client };\n", "");
  types = swap(types, "{ session?: ClientSession }", "{\n  session?: ClientSession;\n  /** Ends the wait for the answer. The server may still do what it was asked. */\n  signal?: AbortSignal;\n}");
  types = types.replaceAll("Needs the option `transactions`.", "Needs a replica set, if only of one member.");
  return { "driver.js": `// Made from packages/node/driver.js by build.js: change that one.\n${read("../node/driver.js")}`, "index.d.ts": `// Made from client.d.ts and packages/node/index.d.ts by build.js: change those.\n${types.trimEnd()}\n` };
};
if (require.main === module) for (const [name, text] of Object.entries(exports.make())) writeFileSync(path.join(__dirname, name), text);
