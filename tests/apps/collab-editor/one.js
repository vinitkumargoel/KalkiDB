import { replay } from "./replay.js";
const [u, s, n] = process.argv.slice(2); const x = await replay(u, +s, +n); console.log(x.log.length, "bad", x.bad.length, x.bad[0]); process.exit(0);
