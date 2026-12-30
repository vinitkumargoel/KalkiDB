// node run.js [check ...]    runs the checks against KalkiDB and MongoDB; see README.md
import { inspect } from "node:util";
import { Cluster } from "./src/servers.js";
import { parity } from "./checks/parity.js";
import { interleave } from "./checks/interleave.js";
import { conflicts } from "./checks/conflicts.js";
import { edges } from "./checks/edges.js";
import { queries } from "./checks/queries.js";
import { load } from "./checks/load.js";
import { crash } from "./checks/crash.js";

const side = { parity, interleave, conflicts, edges, queries }; // the same steps on both, answers compared
const alone = { // each database by itself, the bank's rules must hold
  load: [{}, load], kill: [{}, (o) => crash({ ...o, ways: ["kill"] })], cut: [{}, (o) => crash({ ...o, ways: ["cut"], rounds: 4 })],
  failover: [{ members: 3 }, (o) => crash({ ...o, ways: ["kill", "stepdown", "pause", "stop"], rounds: 4 })],
};
const env = process.env, wanted = process.argv.slice(2), seeds = (env.SEEDS ?? "1").split(",").map(Number);
let bad = 0;
for (const name of wanted.length ? wanted : [...Object.keys(side), ...Object.keys(alone)]) {
  if (side[name]) {
    const ours = await Cluster.start("kalkidb"), theirs = await Cluster.start("mongodb");
    for (const seedNumber of seeds) {
      const r = await side[name]({ ours, theirs, seedNumber, ...(env.STEPS && { steps: Number(env.STEPS) }), ...(env.ROUNDS && { rounds: Number(env.ROUNDS) }) });
      console.log(`${r.name}: ${r.same} answers the same, ${r.differences.length} different`);
      if (env.KINDS) console.log(r.kinds);
      bad += r.differences.length;
    }
    await ours.finish(); await theirs.finish();
  } else if (alone[name]) {
    const [options, check] = alone[name];
    for (const seedNumber of seeds) for (const kind of ["kalkidb", "mongodb"]) {
      const cluster = await Cluster.start(kind, options), r = await check({ kind, cluster, seedNumber });
      console.log(`${r.name}: ${r.wrong.length ? `${r.wrong.length} RULES BROKEN` : "all rules hold"}`, r.numbers);
      if (r.wrong.length) console.log(inspect(r.wrong.slice(0, 5), { depth: 6 }));
      bad += r.wrong.length; await cluster.finish(r.wrong.length > 0);
    }
  } else { console.error(`no such check: ${name}`); process.exit(2); }
}
process.exit(bad ? 1 : 0);
