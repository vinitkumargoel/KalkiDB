// Starts both servers, empty, and keeps them until Ctrl-C.  node up.mjs
import { launch, ready } from "./lib.mjs";
const all = ["mongodb", "kalkidb"].map((k) => launch(k, { fresh: true }));
for (const p of all) { p.gone.then((x) => console.log(p.port, "ended", x)); await ready(p.port); }
console.log("ready:", all.map((p) => `${p.port} (pid ${p.pid})`).join(", "));
process.on("SIGINT", () => { for (const p of all) p.kill("SIGKILL"); process.exit(); });
