// Makes sandpiperdb.node: addon.c with the database in it. SANDPIPERDB_LIBRARY names a libsandpiperdb.a that is built already; otherwise
// cargo builds it.
"use strict";
const { execFileSync } = require("node:child_process");
const { existsSync } = require("node:fs");
const path = require("node:path");

const root = path.join(__dirname, "../..");
const run = (what, args) => execFileSync(what, args, { stdio: "inherit", cwd: root });
let library = process.env.SANDPIPERDB_LIBRARY;
if (!library) {
  run("cargo", ["build", "--release", "-p", "sandpiperdb-library"]);
  library = path.join(root, "target/release/libsandpiperdb.a");
}
// the headers that came with this Node.js; what they declare stays the same for all versions
const headers = process.env.NODE_HEADERS ?? path.join(process.execPath, "../../include/node");
if (!existsSync(path.join(headers, "node_api.h"))) throw new Error(`no node_api.h in ${headers}; NODE_HEADERS can say where it is`);
const flags = ["-O2", "-Wall", "-shared", "-fPIC", "-fvisibility=hidden", "-pthread", `-I${headers}`, `-I${path.join(root, "library/include")}`];
run(process.env.CC ?? "cc", [...flags, "-o", path.join(__dirname, "sandpiperdb.node"), path.join(__dirname, "addon.c"), library, "-Wl,--gc-sections", "-Wl,--exclude-libs,ALL", "-s", "-lm", "-ldl"]);
