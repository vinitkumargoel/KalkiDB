// Makes driver.js and index.d.ts from those of packages/node, so that both packages have the same classes and types. Run it after a change
// to them; `npm test` says when it was forgotten.
import { readFileSync, writeFileSync } from "node:fs";
import { fileURLToPath } from "node:url";

const file = (path) => fileURLToPath(new URL(path, import.meta.url));
const read = (path) => readFileSync(file(path), "utf8");
const swap = (text, from, to) => {
  if (text.split(from).length !== 2) throw Error(`packages/node has changed: there should be one ${JSON.stringify(String(from))}`);
  return text.replace(from, () => to);
};
/** A part of the text, from the line with these words up to a line that closes it. */
const block = (text, start) => {
  const from = text.indexOf(start);
  const end = text.indexOf("\n}\n", from);
  if (from < 0 || end < 0) throw Error(`packages/node has changed: ${start} is gone`);
  return text.slice(from, end + 3);
};
export const make = () => {
  const driver = swap(swap(read("../node/driver.js"), '"use strict";\n', ""), "module.exports = ", "export default ");
  let types = read("../node/index.d.ts");
  types = swap(types, 'import { EventEmitter } from "node:events";\n', "");
  types = swap(types, "with the parts that make sense without a server.", "with the parts that work over HTTP.");
  for (const start of ["export interface ChangeStreamOptions ", "/** Changes, as they happen:"]) types = swap(types, block(types, start), "");
  types = swap(types, block(types, "export interface MongoClientOptions "), "");
  types = swap(types, block(types, "/** A database in a directory of this machine. */"), read("client.d.ts"));
  types = swap(types, "export { MongoClient as Client };\n", "");
  types = swap(types, "{ session?: ClientSession }", "{\n  session?: ClientSession;\n  /** Ends the wait for the answer. The server may still do what it was asked. */\n  signal?: AbortSignal;\n}");
  types = types.replace(/^( *\/\*\* The changes in .*\n)? *watch<.*\n/gm, "").replaceAll("client: MongoClient", "client: Client");
  return { "driver.js": `// Made from packages/node/driver.js by build.js: change that one.\n${driver}`, "index.d.ts": `// Made from client.d.ts and packages/node/index.d.ts by build.js: change those.\n${types.trimEnd()}\n` };
};
if (process.argv[1] === file("build.js")) for (const [name, text] of Object.entries(make())) writeFileSync(file(name), text);
