// Runs Mongoose's own tests with its everyday operations on the fast client.
//   node suite.js mongodb://127.0.0.1:27017/ [9.14.1] [--stock]        --stock: without the package, to compare
// The server should have nothing in it: the tests drop databases. For the tests of transactions and change streams, the address of a replica set
// with ?replicaSet=. Mongoose's sources are kept in ~/.cache/kalkidb-harness.
"use strict";
const { existsSync, mkdirSync } = require("node:fs");
const { execFileSync, spawnSync } = require("node:child_process");
const os = require("node:os");
const path = require("node:path");

if (process.env.KALKIDB_SUITE && require.main !== module) {
  // in the process of the tests, before they load Mongoose
  const { speedUp, status } = require("./fast.js");
  const mongoose = require(process.env.KALKIDB_SUITE);
  speedUp(mongoose);
  const seen = new Map();
  const { close } = mongoose.mongo.MongoClient.prototype;
  mongoose.mongo.MongoClient.prototype.close = function (...args) {
    seen.set(this, status({ getClient: () => this }));
    return close.apply(this, args);
  };
  process.on("exit", () => {
    const sum = { fast: 0, driver: 0 };
    for (const s of seen.values()) {
      sum.fast += s.fast;
      for (const n of Object.values(s.driver)) sum.driver += n;
    }
    if (sum.fast) console.log(`operations of the fast client: ${sum.fast}, of the same kinds by MongoDB's driver: ${sum.driver}`);
  });
} else if (require.main === module) {
  const [url, version = "9.14.1"] = process.argv.slice(2).filter((a) => a !== "--stock");
  if (!url) throw new Error("usage: node suite.js <address> [version] [--stock]");
  const home = process.env.HARNESS_CACHE ?? path.join(os.homedir(), ".cache/kalkidb-harness");
  const dir = path.join(home, `mongoose-${version}`);
  if (!existsSync(dir)) {
    mkdirSync(home, { recursive: true });
    execFileSync("git", ["clone", "-q", "--depth", "1", "-b", version, "https://github.com/Automattic/mongoose.git", dir], { stdio: "inherit" });
  }
  if (!existsSync(path.join(dir, "node_modules"))) execFileSync("npm", ["install", "--no-audit", "--no-fund", "--ignore-scripts"], { cwd: dir, stdio: "inherit" });
  const env = { ...process.env, MONGOOSE_TEST_URI: url };
  if (url.includes("replicaSet=")) Object.assign(env, { START_REPLICA_SET: "1", MONGOOSE_REPLSET_URI: url });
  if (!process.argv.includes("--stock")) Object.assign(env, { KALKIDB_SUITE: dir, NODE_OPTIONS: `--require=${JSON.stringify(__filename)}` });
  const args = ["node_modules/mocha/bin/mocha.js", "--exit", "--reporter", "dot", "--timeout", "30000", "--ignore", "test/encryption/**/*.test.js", "./test/**/*.test.js"];
  process.exitCode = spawnSync(process.execPath, args, { cwd: dir, env, stdio: "inherit" }).status ?? 1;
}
