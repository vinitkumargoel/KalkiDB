// Makes the numbers section from the repository's own files, so that no figure is typed by hand:
//   node website/src/numbers/build.mjs          writes numbers.html, strip.html and numbers.json
//   node website/src/numbers/build.mjs --check  fails if they are out of date
// The HTML has every figure in it. numbers.js only adds the motion, so the section also reads without it.
import { readFileSync, writeFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { dirname, join } from "node:path";

const here = dirname(fileURLToPath(import.meta.url));
const root = join(here, "../../..");
const text = (path) => readFileSync(join(root, path), "utf8");
const json = (path) => JSON.parse(text(path));

const bench = json("docs/benchmarks.json");
const latency = json("docs/scenarios/data/latency.json");
const growth = json("docs/scenarios/data/growth.json");
const compat = text("docs/compatibility.md");

const must = (value, what) => {
  if (value === undefined || value === null) throw new Error(`not found: ${what}`);
  return value;
};
const code = (html) => html.replace(/`([^`]+)`/g, "<code>$1</code>");
const esc = (s) => String(s).replace(/[&<>"]/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;" })[c]);
const num = (n) => n.toLocaleString("en-US", { maximumFractionDigits: 3 });
const UNITS = { "per second": "/s", ms: "ms", s: "s", MB: "MB" };
const value = (n, unit) => (n === undefined ? "" : `${num(n)}${unit === "per second" ? "" : " "}${UNITS[unit]}`);
const times = (x) => `${x >= 10 ? num(Math.round(x)) : x >= 0.995 ? (Math.round(x * 10 + 1e-9) / 10).toFixed(1) : x.toFixed(2)}x`;
const label = (row) => row.label.replace(/, \/s$/, "").replace(/, documents\/s$/, ", documents");

// Who the lead is over, and how many times as good KalkiDB is, from the values shown: the rounded leads of the file would be rounded twice.
// Where the library differs as well as the database, only the same library on both sides counts.
const PAIRS = [["kalkidb", "mongodb"], ["kalkidb", "sqlite"], ["kalkidb_kalkidbs_client", "mongodb_kalkidbs_client"], ["kalkidb_with_package", "mongodb_with_package"]];
const leadOf = (r) => {
  const pair = PAIRS.find(([us, them]) => r.values[us] !== undefined && r.values[them] !== undefined);
  if (!pair) return null;
  const [us, them] = pair.map((k) => r.values[k]);
  return [pair[1] === "sqlite" ? "SQLite" : "MongoDB", r.better === "higher" ? us / them : them / us];
};

const section = (id) => must(bench.sections.find((s) => s.id === id), id);
const row = (sectionId, id) => must(section(sectionId).rows.find((r) => r.id === `${sectionId}.${id}`), id);

const NAMES = {
  kalkidb: "KalkiDB", mongodb: "MongoDB", documentdb: "DocumentDB", sqlite: "SQLite", sqlite_json: "SQLite, JSON",
  kalkidb_before: "KalkiDB before", kalkidb_kalkidbs_client: "KalkiDB, our client", mongodb_kalkidbs_client: "MongoDB, our client",
  kalkidb_mongodbs_driver: "KalkiDB, MongoDB's driver", mongodb_mongodbs_driver: "MongoDB, its driver",
  kalkidb_with_package: "KalkiDB, our package", mongodb_with_package: "MongoDB, our package", kalkidb_plain: "KalkiDB, plain Mongoose",
  mongodb_plain: "MongoDB, plain Mongoose", mongoose: "Mongoose", mongoose_lean: "Mongoose, lean()", mongodbs_driver: "MongoDB's driver",
  kalkidbs_client: "Our client",
};
const nameOf = (key) => must(NAMES[key], `a name for ${key}`);

// ---- What the figures are, in one place

const total = must(compat.match(/\*\*Total\*\*.*?\*\*(\d+)\*\*.*?\*\*(\d+)\*\*.*?\*\*(\d+)\*\*.*?\*\*([\d,]+) of ([\d,]+)\*\*/), "compatibility total");
const areas = [...compat.matchAll(/^\| ([^|*]+?) \| (\d+) \| (\d+) \| (\d+) \| ([\d,]+) of ([\d,]+) \|$/gm)].map((m) => ({
  name: m[1], works: +m[2], partly: +m[3], missing: +m[4], passed: +m[5].replace(/,/g, ""), cases: +m[6].replace(/,/g, ""),
}));
const compatibility = {
  works: +total[1], partly: +total[2], missing: +total[3], passed: +total[4].replace(/,/g, ""), cases: +total[5].replace(/,/g, ""), areas,
};
for (const key of ["works", "partly", "missing", "passed", "cases"])
  if (areas.reduce((sum, a) => sum + a[key], 0) !== compatibility[key]) throw new Error(`compatibility.md: the areas don't add up to the total (${key})`);

const ESTIMATE = "KalkiDB's figures here are estimates for the machine the others were measured on.";
// What the site leads with: both databases measured on one machine on one day. "server" has the estimates, which stand beside DocumentDB.
const LEAD = "check";
const TEST = "Both on one machine on 29 December 2026: 2 cores for the server, 1 million documents, 64 connections, medians. MongoDB 9.0.9, KalkiDB 9625c25 with <code>--threads 2</code>.";
const reads = row(LEAD, "read-by-id-64-connections");
const inserts = row(LEAD, "insert");
const memory = row(LEAD, "own-memory-1m-documents-loaded");
const steadyMs = (server, p) => latency.steady.mixed[server]["10000"].all_us[p].median / 1000;
const tail = { kalkidb: +steadyMs("kalkidb", "p99").toPrecision(2), mongodb: +steadyMs("mongodb", "p99").toPrecision(2) };
const share = (Math.floor((1000 * compatibility.passed) / compatibility.cases) / 10).toFixed(1);

const plain = (html) => html.replace(/<[^>]+>/g, "");
const speed = (id, title, r) => ({ id, title, pair: [r.values.kalkidb, r.values.mongodb], value: r.values.kalkidb, unit: "a second", line: `MongoDB ${num(r.values.mongodb)}`, lead: `${times(leadOf(r)[1])} as many`, measured: true, conditions: plain(TEST), source: "docs/benchmarks.md" });
const headline = [
  speed("reads", "Reads by id", reads),
  speed("inserts", "Inserts", inserts),
  { id: "memory", title: "Own memory", pair: [memory.values.kalkidb, memory.values.mongodb], value: memory.values.kalkidb, unit: "MB", line: `MongoDB ${num(memory.values.mongodb)} MB`, lead: `1/${Math.round(memory.values.mongodb / memory.values.kalkidb)} of it`, measured: true, conditions: "Both on one machine on 29 December 2026, 1 million documents loaded. The system's file cache, which KalkiDB relies on, is not counted.", source: "docs/benchmarks.md" },
  { id: "tail", title: "99% of answers within", pair: [tail.kalkidb, tail.mongodb], value: tail.kalkidb, unit: "ms", line: `MongoDB ${tail.mongodb} ms`, lead: "", measured: true, conditions: "10,000 mixed requests a second for 130 seconds, both on one machine on 29 December 2026, medians of three rounds. KalkiDB at 21a66c9.", source: "docs/scenarios/latency.md" },
  { id: "answers", title: "Same answer as MongoDB", value: compatibility.passed, unit: `of ${num(compatibility.cases)} cases`, line: `${compatibility.works} of ${compatibility.works + compatibility.partly + compatibility.missing} features in full`, lead: "", measured: true, conditions: "Each case ran on both on 26 December 2026 and the full answers were compared. MongoDB 9.0.9, KalkiDB d0a6768.", source: "docs/compatibility.md" },
];

const lanes = [["read-by-id-64-connections", "Reads"], ["insert", "Inserts"], ["update", "Updates"], ["mixed-reads-and-writes", "Mixed"], ["indexed-query", "Indexed queries"]].map(([id, title]) => ({ id, title, values: row(LEAD, id).values, lead: times(leadOf(row(LEAD, id))[1]) }));

const whole = section("whole").rows.map((r, i) => {
  const other = section("whole-indexed").rows[i];
  if (other.label !== r.label) throw new Error(`whole and whole-indexed differ at ${r.label}`);
  return { label: r.label, plain: r.values, indexed: other.values };
});

// The round whose slowest answers are the medians of the three, for both servers: 14.8 and 60.5 ms.
const ROUND = 3;
const steady = (server) => must(latency.steady_timelines.find((t) => t.round === ROUND && t.server === server && t.rate === 10000), server);
const timeline = {
  step: latency.steady_timelines_step_s,
  kalkidb: steady("kalkidb").p50_p99_max_us.map(([, p99, max]) => [p99 / 1000, max / 1000]),
  mongodb: steady("mongodb").p50_p99_max_us.map(([, p99, max]) => [p99 / 1000, max / 1000]),
};
// How many of the half seconds had 1% of the answers take longer than 1 ms.
const over = (server) => timeline[server].filter(([p99]) => p99 > 1).length;

const at = (size, path, server) => {
  const [work, ...rest] = path.split(".");
  return must(rest.reduce((o, k) => o?.[k], growth.results[size]?.[work]?.[server])?.median, `${size} ${path} ${server}`);
};
const GROWTH = [
  { id: "read", title: "Reads", what: "Reads by id a second, 64 connections", unit: "per second", better: "higher", path: "read-64.ops_s" },
  { id: "update", title: "Updates", what: "Updates by id a second, 64 connections", unit: "per second", better: "higher", path: "update-64.ops_s" },
  { id: "memory", title: "Memory", what: "Own memory, loaded and indexed", unit: "MB", better: "lower", path: "size.own" },
  { id: "disk", title: "Disk", what: "Disk, all files", unit: "MB", better: "lower", path: "size.files_total_mb" },
  { id: "start", title: "Start", what: "Start with a cold cache, until the first document is found", unit: "s", better: "lower", path: "start.secs" },
].map(({ path, ...m }) => ({ ...m, kalkidb: growth.sizes.map((s) => at(s, path, "kalkidb")), mongodb: growth.sizes.map((s) => at(s, path, "mongodb")) }));

// The file of all growth figures and the summary in benchmarks.json must say the same about the largest size.
for (const [id, name] of [["read", "Reads by id, 100 million"], ["update", "Updates, 100 million, 64 connections"], ["memory", "Own memory, 100 million"], ["disk", "Disk, 100 million"], ["start", "Start, 100 million"]]) {
  const summary = must(bench.scenarios.find((s) => s.id === "growth").rows.find((r) => r.label === name), name).values;
  const all = GROWTH.find((m) => m.id === id);
  for (const who of ["kalkidb", "mongodb"]) if (Math.abs(all[who].at(-1) - summary[who]) > 0.5) throw new Error(`growth: ${name}, ${who}: ${all[who].at(-1)} and ${summary[who]}`);
}

// ---- File storage, from the section "What it costs" of docs/files.md. No other product was measured.

const files = (() => {
  const page = text("docs/files.md");
  const part = must(page.match(/\n## What it costs\n([\s\S]*?)\n## /), "files.md: What it costs")[1];
  const cells = new Map([...part.matchAll(/^\| ([^|\n]+?) \| ([^|\n]+?) \|$/gm)].map((m) => [m[1], m[2]]));
  const cell = (name) => must(cells.get(name), `files.md: ${name}`);
  const read = (name, pattern) => must(cell(name).match(pattern), `files.md: ${name}`).slice(1);
  const amount = (name) => {
    const [n, unit] = read(name, /^([\d,.]+) (.+)$/);
    return { n: +n.replace(/,/g, ""), unit };
  };
  const [small] = read("A file of 10 KB, one after the other, in and out", /^(.+)$/);
  const slowDisk = must(part.match(/- \*\*(A disk that needs long[^*]+)\*\*([\s\S]*?)(?=\n\n|\n- )/), "files.md: slow disks");
  const beside = [...part.matchAll(/^\| ([^|\n]+?) \| ([^|\n]+ ms) \| ([^|\n]+ ms) \|$/gm)].map((m) => [m[1], m[2], m[3]]);
  if (beside.length !== 3) throw new Error("files.md: the table of the database beside the files");
  return {
    conditions: must(part.match(/^\s*(Measured on [^\n]+)/), "files.md: conditions")[1],
    slowDisk: (slowDisk[1] + slowDisk[2]).replace(/\s+/g, " "),
    beside,
    main: [
      { ...amount("Storing them, 8 at a time"), title: "Files stored", test: "A million files of 4 KB, 8 at a time." },
      { ...amount("Opening any one of them"), title: "To open one", test: "Any one of the million files." },
      { ...amount("The server's own memory with them, index included"), title: "Own memory", test: "The server with a million files, index included." },
      { ...amount("A file of 200 MB, one connection, in"), title: "Upload", test: "One file of 200 MB, one connection." },
      { ...amount("The same, out, from the system's cache"), title: "Download", test: "The same file, from the system's cache." },
    ],
    more: [
      ["A file of 10 KB, one after the other, in and out", small],
      ["A list of the 1,000 files of a folder", cell("A list of the 1,000 files of a folder")],
      ["A list of the 1,000 folders", cell("A list of the 1,000 folders")],
      ["With a million files in one folder: a page of the list, wherever it is", cell("With all of them in one folder: a page of the list, wherever it is")],
      ["Start after a stop, and after a kill", cell("Start after a stop, and after a kill")],
    ],
  };
})();
const figure = (f) => `<strong><span data-count="${f.n}">${num(f.n)}</span> <small>${f.unit}</small></strong>`;

// ---- Every table of benchmarks.json, as one list

const PARTS = [
  ["Server", (id) => ["server", "footprint", "whole", "whole-indexed", "check"].includes(id)],
  ["Small server", (id) => id.startsWith("small")],
  ["From Node.js", (id) => id.startsWith("nodejs")],
  ["Instead of SQLite", (id) => id.startsWith("sqlite")],
];
const groups = [
  ...PARTS.flatMap(([part, has]) => bench.sections.filter((s) => has(s.id)).map((s) => ({ part, id: s.id, title: s.title, note: conditionsOf(s), source: s.source, rows: s.rows }))),
  ...bench.scenarios.map((s) => ({ part: "Twelve more situations", id: s.id, title: s.title, note: `${s.what} ${s.note}`, source: s.page, rows: s.rows })),
];
if (groups.length !== bench.sections.length + bench.scenarios.length) throw new Error("a section of benchmarks.json has no place here");

function conditionsOf(s) {
  const parts = [];
  if (["server", "footprint", "whole", "whole-indexed"].includes(s.id) || s.id.startsWith("sqlite") || s.id === "small" || s.id === "small-p99")
    parts.push("KalkiDB's speeds are estimates: old and new builds took turns on another machine, and each figure is the published one times new / old.");
  if (s.setup) parts.push(`${s.setup.date}, ${num(s.setup.documents)} documents, 4 cores of a virtual machine: ${s.setup.cores}. ${s.setup.figures[0].toUpperCase()}${s.setup.figures.slice(1)}.`);
  if (s.note) parts.push(s.note);
  return parts.join(" ").replace(/\bshow (mongodb_\w+) beside it/g, (_, k) => `look at "${nameOf(k)}" beside it`).replace(/\b(kalkidb|mongodb)_[a-z_]+\b/g, (k) => (NAMES[k] ? `"${NAMES[k]}"` : k)).replace("The names in values are database_library. ", "");
}

// ---- HTML

const LOW = 0.01, HIGH = 2000;
const place = (x) => (100 * (Math.log10(Math.min(HIGH, Math.max(LOW, x))) - Math.log10(LOW))) / (Math.log10(HIGH) - Math.log10(LOW));
const swatch = (who) => `<i class="n-key n-${who}"></i>`;
const legend = (...who) => `<p class="n-legend">${who.map((w) => `<span>${swatch(w)}${nameOf(w)}</span>`).join("")}</p>`;
const source = (s) => `<span class="n-source">Source: <code>${esc(s)}</code></span>`;
const head = (id, title, lead, proof = "") => `<header class="n-head"><h2 id="n-${id}">${title}</h2><p>${lead}</p>${proof}</header>`;
const tabs = (name, items, chosen = 0) => `<div class="n-tabs" role="group" aria-label="${esc(name)}">${items.map((t, i) => `<button type="button" data-tab="${t.id}"${t.values ? ` data-values="${esc(JSON.stringify(t.values))}"` : ""}${t.lead ? ` data-lead="${t.lead}"` : ""} aria-pressed="${i === chosen}">${esc(t.title)}</button>`).join("")}</div>`;
// How a block's figures came about. It stands with every block, so that a picture of one still says it.
const MEASURED = '<span class="n-proof">Measured on one machine</span>';
const ESTIMATED = '<span class="n-proof n-guess">KalkiDB estimated</span>';

// Amounts as marks that can be counted: rows of a fixed number, filled column by column, so the length compares like a bar's.
// All lanes and all tabs of a block share one scale. numbers.js draws them.
const ROWS = { wide: 5, narrow: 10 };
const units = ({ who, first, most, per, rows = ROWS, suffix, digits = "" }) => who.map((w) => `<div class="n-lane" data-who="${w}" style="--wide:${rows.wide};--narrow:${rows.narrow};--wide-across:${Math.ceil(most / per / rows.wide)};--narrow-across:${Math.ceil(most / per / rows.narrow)}"><span class="n-who">${swatch(w)}${nameOf(w)}</span><span class="n-rate"><b data-rate${digits}>${num(first[w])}</b> ${suffix}</span><canvas class="n-units" aria-hidden="true"></canvas></div>`).join("\n");
const most = (list, who) => Math.max(...list.flatMap((l) => who.map((w) => l.values[w])));
const BOTH = ["kalkidb", "mongodb"];

const second = (heading) => `<div class="n-second" data-units data-per="1000" data-ms="1000">
${heading}
<div class="n-bar">${tabs("Kind of work", lanes)}<button type="button" class="n-button" data-again hidden>Run it again</button></div>
<div class="n-card">
${units({ who: BOTH, first: lanes[0].values, most: most(lanes, BOTH), per: 1000, suffix: "a second" })}
<p class="n-verdict"><b data-times>${lanes[0].lead}</b> as many as MongoDB. One dot is 1,000 answers.</p>
</div>
<p class="n-foot">${TEST} With one connection the lead is ${times(leadOf(row(LEAD, "read-by-id-1-connection"))[1])} for reads and ${times(leadOf(row(LEAD, "insert-1-connection"))[1])} for inserts. ${source("docs/benchmarks.md")}</p>
</div>`;

// The slowest 1% of each half second as two lines, drawn here so that the homepage needs no data for them.
const spark = (() => {
  const W = 360, H = 120, LOW = 0.03, HIGH = 100;
  const path = (who) => timeline[who].map(([p99], i, all) => `${i ? "L" : "M"}${((W * i) / (all.length - 1)).toFixed(1)} ${(H - (H * Math.log(p99 / LOW)) / Math.log(HIGH / LOW)).toFixed(1)}`).join("");
  return `<svg class="n-spark" viewBox="0 -2 ${W} ${H + 4}" preserveAspectRatio="none" aria-hidden="true">${["mongodb", "kalkidb"].map((w) => `<path class="n-${w}" pathLength="1" d="${path(w)}"/>`).join("")}</svg>`;
})();
const versus = (a, b, unit) => `<dl class="n-versus">${[["kalkidb", a], ["mongodb", b]].map(([w, v]) => `<div><dt>${swatch(w)}${nameOf(w)}</dt><dd><b>${num(v)}</b> ${unit}</dd></div>`).join("")}</dl>`;
const cellsOf = (list) => `<div class="n-cells" aria-hidden="true">${"<i></i>".repeat(list.works)}${'<i class="n-partly"></i>'.repeat(list.partly)}${'<i class="n-missing"></i>'.repeat(list.missing)}</div>`;

const trio = `<ul class="n-trio">
<li data-units data-per="1" data-ms="1200"><h3>${num(memory.values.kalkidb)} MB of memory against ${num(memory.values.mongodb)}</h3><p>The server's own memory with 1 million documents. One square is 1 MB.</p>
<div class="n-pairs">${units({ who: BOTH, first: memory.values, most: Math.max(memory.values.kalkidb, memory.values.mongodb), per: 1, rows: { wide: 14, narrow: 14 }, suffix: "MB" })}</div>
<p class="n-foot">Both on one machine, 29 December 2026. The system's file cache, which KalkiDB relies on, is not counted. <a href="/numbers#memory">More about memory</a></p></li>
<li><h3>Quick answers, second after second</h3><p>Time within which 99% were answered, at 10,000 mixed requests a second for 130 seconds.</p>
${versus(tail.kalkidb, tail.mongodb, "ms")}
<div class="n-sparkbox" data-reveal>${spark}</div>
<p class="n-foot">Each step up in the picture is ten times as long. Both on one machine, 29 December 2026. <a href="/numbers#load">See it with its scale</a></p></li>
<li><h3>${share}% the same answers as MongoDB</h3><p>${num(compatibility.passed)} of ${num(compatibility.cases)} cases gave MongoDB's exact answer. One square is one feature.</p>
<div data-reveal>${cellsOf(compatibility)}</div>
<p class="n-legend"><span><i class="n-key n-kalkidb"></i>${compatibility.works} in full</span><span><i class="n-key n-partly"></i>${compatibility.partly} in part</span></p>
<p class="n-foot">Compared with MongoDB 9.0.9 on 26 December 2026. <a href="/numbers#compatibility">Area by area</a></p></li>
</ul>`;

const homeFiles = `<div class="n-homefiles">
<div class="n-homefiles-head"><h3>The same server stores files, over S3's protocol</h3><p>What S3-compatible file storage costs beside the database. <a href="/numbers#files">File storage measurements and their tests</a></p></div>
<ul>
${files.main.filter((f) => f.title !== "Upload" && f.title !== "Download").map((f) => `<li>${figure(f)}<span>${{ "Files stored": "stored, of 4 KB each", "To open one": "to open one of a million", "Own memory": "of its own memory with a million" }[f.title]}</span></li>`).join("\n")}
</ul>
<p class="n-foot">${esc(files.conditions)} New and in beta. No other product was measured. ${source("docs/files.md")}</p>
</div>`;

const filesBlock = `<section class="n-block" id="files" aria-labelledby="n-files">
${head("files", "File storage over S3's protocol", "The same server that runs the database also stores files for S3 clients. These are its own figures: no other product was measured, so nothing here is a comparison.")}
<ul class="n-ledger">
${files.main.map((f) => `<li><span class="n-label">${f.title}</span>${figure(f)}<span class="n-test">${f.test}</span></li>`).join("\n")}
</ul>
<div class="n-split">
<div><h3>More of the same test</h3>
<dl class="n-list">${files.more.map(([t, v]) => `<div><dt>${esc(t)}</dt><dd>${esc(v)}</dd></div>`).join("")}</dl></div>
<div><h3>The database while files move</h3>
<p class="n-what-small">One client that reads and updates single documents in turn. Time for the typical request and for the slowest 1%. It gets slower while files move.</p>
<div class="n-scroll" data-name="The database while files move"><table class="n-table n-beside"><thead><tr><th scope="col">Beside</th><th scope="col">Read</th><th scope="col">Update</th></tr></thead><tbody>
${files.beside.map(([t, r, u]) => `<tr><th scope="row">${esc(t)}</th><td>${esc(r)}</td><td>${esc(u)}</td></tr>`).join("\n")}
</tbody></table></div></div>
</div>
<p class="n-foot">${esc(files.conditions)} ${esc(files.slowDisk)} File storage is new, from the end of December 2026, and off until the server is started with <code>--auth --s3 31017</code>. <a href="/guide/files">How to set up S3-compatible file storage</a>. ${source("docs/files.md")}</p>
</section>`;

const speedBlock = `<section id="speed" aria-labelledby="n-race">
${second(`<header class="n-opening"><h2 id="n-race">One second of work, counted in real time</h2>${MEASURED}</header>`)}
</section>`;

// Each kind of work as a place on one scale: MongoDB stands at 1x, further right is better.
const leads = (id, who, low, hidden) => {
  const spot = (x) => {
    const at = (100 * Math.log10(x / low)) / Math.log10(1000 / low);
    if (at < 0 || at > 100.01) throw new Error(`${id}: ${x}x is off the scale`);
    return at;
  };
  const marks = [0.01, 0.1, 1, 10, 100, 1000].filter((x) => x >= low);
  const rows = section(id).rows.filter((r) => r.unit !== "MB").map((r) => ({ r, lead: leadOf(r)[1] })).sort((a, b) => b.lead - a.lead);
  const rel = (r, w) => (r.better === "higher" ? r.values[w] / r.values.mongodb : r.values.mongodb / r.values[w]);
  return `<div class="n-view" data-view="${id}"${hidden ? " data-off" : ""}><table class="n-table n-leads" data-reveal style="--one:${spot(1).toFixed(2)}%"><caption class="n-sr">${esc(section(id).title)}</caption><thead><tr><th scope="col">Work</th><th scope="col" class="n-axis"><span class="n-sr">Compared with MongoDB</span><span aria-hidden="true">${marks.map((x) => `<i style="left:${spot(x).toFixed(2)}%">${num(x)}x</i>`).join("")}</span></th>${who.map((w) => `<th scope="col">${swatch(w)}${nameOf(w)}</th>`).join("")}<th scope="col">Lead</th></tr></thead><tbody>
${rows.map(({ r, lead }, n) => `<tr style="--i:${n}"><th scope="row">${code(esc(label(r)))}</th><td class="n-plot" aria-hidden="true"><span><i class="n-span" style="--from:${spot(1).toFixed(2)}%;--to:${spot(lead).toFixed(2)}%"></i>${[...who].reverse().map((w) => `<i class="n-spot n-${w}" style="--x:${spot(rel(r, w)).toFixed(2)}%"></i>`).join("")}</span></td>${who.map((w) => `<td data-name="${nameOf(w)}">${value(r.values[w], r.unit)}</td>`).join("")}<td>${times(lead)}</td></tr>`).join("\n")}
</tbody></table>
<p class="n-foot">${id === "check" ? `${TEST} "1 connection" has one; group by has 16, the full scan 2 and the bulk load 8.` : `2 cores for the server, 1 million documents. MongoDB 9.0.9 and DocumentDB 1.3.0 were measured on 26 December 2026. KalkiDB was measured on a faster machine on the 29th and converted to theirs, so its figures are estimates. The bulk load is for commit c80b6b1. DocumentDB ran without waiting for the disk, except for <code>j: true</code>, so that all three promise the same.`} Full scans and groups are answered from columns kept in memory; the first query or two for a field still read the documents. ${source("docs/benchmarks.md")}</p></div>`;
};
const work = `<section class="n-block" id="work" aria-labelledby="n-work" data-work>
${head("work", "Every kind of work, on one scale", "MongoDB stands at 1x in every row, and further right is better. Each line of the scale is ten times the one before.")}
<div class="n-bar">${tabs("Which measurement", [{ id: "check", title: "Measured on one machine" }, { id: "server", title: "With DocumentDB, KalkiDB estimated" }])}</div>
<div class="n-card">
${leads("check", BOTH, 0.7)}
${leads("server", ["kalkidb", "mongodb", "documentdb"], 0.01, true)}
</div>
</section>`;

const sum = (which, who) => whole.reduce((t, q) => t + q[which][who], 0);
const longest = Math.max(sum("plain", "mongodb"), sum("plain", "kalkidb"));
const replay = `<section class="n-block" id="queries" aria-labelledby="n-replay" data-replay>
${head("replay", "Fifteen questions about a million documents", "Counts, totals, groups and searches, one after the other. The clocks run for as long as each database took, and each piece of a bar is one question.", ESTIMATED)}
<div class="n-bar">${tabs("Indexes", [{ id: "plain", title: "No fitting index" }, { id: "indexed", title: "An index for each" }])}<button type="button" class="n-button" data-play hidden>Play again</button></div>
<div class="n-card">
<div class="n-clocks">
${BOTH.map((who) => `<div class="n-clock" data-who="${who}"><span class="n-who">${swatch(who)}${nameOf(who)}</span><strong><span data-clock>${num(Math.round(sum("plain", who)))}</span> <small>ms</small></strong><span class="n-now" data-now aria-hidden="true">All 15 answered</span><div class="n-track" aria-hidden="true">${whole.map((q) => `<i class="n-fill n-${who}" style="width:${((100 * q.plain[who]) / longest).toFixed(3)}%"></i>`).join("")}</div></div>`).join("\n")}
</div>
<div class="n-scroll" data-name="Milliseconds for each query"><table class="n-table" data-queries><caption class="n-sr">Milliseconds for each query</caption><thead><tr><th scope="col">Query</th><th scope="col">KalkiDB, ms</th><th scope="col">MongoDB, ms</th><th scope="col">Faster</th></tr></thead><tbody>
${whole.map((q) => `<tr><th scope="row">${esc(q.label)}</th><td data-k>${num(q.plain.kalkidb)}</td><td data-m>${num(q.plain.mongodb)}</td><td data-x>${times(q.plain.mongodb / q.plain.kalkidb)}</td></tr>`).join("\n")}
</tbody></table></div>
<noscript><div class="n-scroll"><table class="n-table"><caption>With an index made for each query</caption><thead><tr><th scope="col">Query</th><th scope="col">KalkiDB, ms</th><th scope="col">MongoDB, ms</th><th scope="col">Faster</th></tr></thead><tbody>
${whole.map((q) => `<tr><th scope="row">${esc(q.label)}</th><td>${num(q.indexed.kalkidb)}</td><td>${num(q.indexed.mongodb)}</td><td>${times(q.indexed.mongodb / q.indexed.kalkidb)}</td></tr>`).join("\n")}
</tbody></table></div></noscript>
</div>
<p class="n-foot">One connection, medians of three rounds on 28 December 2026. The clock adds up the time of each query. KalkiDB answers from columns: the first query or two for a field make them, which took 30 to 500 ms and is not in these times. ${ESTIMATE} ${source("docs/benchmarks.md")}</p>
</section>`;

const THREE = ["kalkidb", "documentdb", "mongodb"];
const stages = [["own-memory-idle", "Just started"], ["own-memory-1m-documents-loaded", "1 million loaded"], ["own-memory-with-a-second-index", "With a second index"], ["own-memory-end-of-the-round", "After all the work"], ["disk-1m-documents-loaded", "On disk"]].map(([id, title]) => ({ id, title, values: row("footprint", id).values }));
const LOADED = 1;
const largest = GROWTH.find((m) => m.id === "memory");
const atMost = [largest.kalkidb.at(-1), largest.mongodb.at(-1)];
const squares = `<section class="n-block" id="memory" aria-labelledby="n-memory" data-units data-per="1" data-ms="900" data-move>
${head("memory", "Memory and disk for a million documents", "One square is one megabyte. Memory is the server's own, without the system's file cache.", ESTIMATED)}
<div class="n-bar">${tabs("When", stages, LOADED)}</div>
<div class="n-card">
${units({ who: THREE, first: stages[LOADED].values, most: most(stages, THREE), per: 1, rows: { wide: 8, narrow: 20 }, suffix: "MB" })}
</div>
<noscript><div class="n-scroll"><table class="n-table"><caption class="n-sr">Memory and disk in MB</caption><thead><tr><th scope="col">MB</th>${THREE.map((w) => `<th scope="col">${nameOf(w)}</th>`).join("")}</tr></thead><tbody>
${stages.map((s) => `<tr><th scope="row">${s.title}</th>${THREE.map((w) => `<td>${num(s.values[w])}</td>`).join("")}</tr>`).join("\n")}
</tbody></table></div></noscript>
<p class="n-foot">On one machine, measured, it was ${num(memory.values.kalkidb)} MB for KalkiDB and ${num(memory.values.mongodb)} MB for MongoDB with 1 million documents. KalkiDB relies on the file cache: reads are slower until it has filled. Its own memory grows with the data, because indexes must fit in it: with 100 million documents on 4 GB it took ${num(Math.round(atMost[0]))} MB and MongoDB ${num(Math.round(atMost[1]))} MB. ${source("docs/benchmarks.md")}, <span class="n-source"><code>docs/scenarios/growth.md</code></span></p>
</section>`;

const steadyBlock = `<section class="n-block" id="load" aria-labelledby="n-steady" data-steady>
${head("steady", "130 seconds of steady load", "10,000 mixed requests a second. The lines are the time within which 99% were answered, for each half second. Played at 20 times the speed.", MEASURED)}
<div class="n-bar">${legend("kalkidb", "mongodb")}<button type="button" class="n-button" data-play hidden>Play again</button></div>
<div class="n-card">
<div class="n-chart" data-chart role="img" aria-label="Response times over 130 seconds. The slowest 1% took longer than 1 ms in ${over("kalkidb")} of ${timeline.kalkidb.length} half seconds with KalkiDB and in ${over("mongodb")} with MongoDB."></div>
<dl class="n-facts">
${[["99% answered within", "p99"], ["99.9% answered within", "p999"], ["The slowest answer", "max"]].map(([t, p]) => `<div><dt>${t}</dt><dd>${swatch("kalkidb")}<b>${num(+steadyMs("kalkidb", p).toPrecision(2))} ms</b></dd><dd>${swatch("mongodb")}<b>${num(+steadyMs("mongodb", p).toPrecision(3))} ms</b></dd></div>`).join("\n")}
<div><dt>Half seconds with 1% over 1 ms</dt>${BOTH.map((w) => `<dd>${swatch(w)}<b>${over(w)} of ${timeline[w].length}</b></dd>`).join("")}</div>
</dl>
</div>
<p class="n-foot">2 cores, 1 million documents, both measured on 29 December 2026 on one machine, KalkiDB at 21a66c9. The figures are medians of three rounds; the lines are round ${ROUND}. KalkiDB stalls too, for up to 33 ms in the worst round. ${source("docs/scenarios/latency.md")}</p>
</section>`;

const growthBlock = `<section class="n-block" id="growth" aria-labelledby="n-growth" data-growth>
${head("growth", "From 100,000 to 100 million documents", "2 cores and 4 GB. KalkiDB does more reads and updates at each size. As the data grows, MongoDB takes less disk and starts faster.", MEASURED)}
<div class="n-bar">${tabs("Measure", GROWTH)}${legend("kalkidb", "mongodb")}</div>
<div class="n-card"><p class="n-what" data-what>${GROWTH[0].what}</p><div class="n-chart" data-chart></div>
<details class="n-rest"><summary>All five as a table</summary><div class="n-scroll" data-name="As the data grows"><table class="n-table"><caption class="n-sr">KalkiDB and MongoDB as the data grows</caption><thead><tr><th scope="col">Documents</th>${growth.sizes.map((s) => `<th scope="col">${num(s)}</th>`).join("")}</tr></thead><tbody>
${GROWTH.flatMap((m) => ["kalkidb", "mongodb"].map((who) => `<tr><th scope="row">${m.title}, ${nameOf(who)}</th>${m[who].map((v) => `<td>${value(v, m.unit)}</td>`).join("")}</tr>`)).join("\n")}
</tbody></table></div></details></div>
<p class="n-foot">Medians of three rounds on 29 December 2026, KalkiDB at 21a66c9. Its indexes must fit in memory. ${source("docs/scenarios/growth.md")}</p>
</section>`;

const compatBlock = `<section class="n-block" id="compatibility" aria-labelledby="n-compat" data-compat>
${head("compat", `${num(compatibility.passed)} of ${num(compatibility.cases)} answers are MongoDB's`, `One square is one feature. ${compatibility.works} give MongoDB's answer in every case, ${compatibility.partly} differ in part, and ${compatibility.missing === 0 ? "none is missing" : `${compatibility.missing} are missing`}.`)}
<p class="n-legend"><span><i class="n-key n-kalkidb"></i>Same in every case</span><span><i class="n-key n-partly"></i>Differs in part</span></p>
<div class="n-card n-areas">
${areas.map((a) => `<div class="n-area" data-reveal><h3>${esc(a.name)}</h3><p>${num(a.passed)} of ${num(a.cases)} cases</p>${cellsOf(a)}<span class="n-sr">${a.works} features work, ${a.partly} partly${a.missing ? `, ${a.missing} are missing` : ""}.</span></div>`).join("\n")}
</div>
<p class="n-foot">26 December 2026, commit d0a6768, against MongoDB 9.0.9. ${source("docs/compatibility.md")}</p>
</section>`;

const SCALE = [0.01, 0.1, 1, 10, 100, 1000];
const table = (g) => {
  const keys = [...new Set(g.rows.flatMap((r) => Object.keys(r.values)))];
  const against = leadOf(g.rows[0])?.[0];
  return `<div class="n-scroll" data-name="${esc(g.title)}"><table class="n-table"><thead><tr><th scope="col">${g.id === "small-p99" ? "Clients" : "Work"}</th>${keys.map((k) => `<th scope="col">${esc(nameOf(k))}</th>`).join("")}${against ? `<th scope="col">Against ${against}</th>` : ""}</tr></thead><tbody>
${g.rows.map((r) => {
  const lead = leadOf(r);
  return `<tr${lead && lead[1] < 0.995 ? ' class="n-behind"' : ""}><th scope="row">${code(esc(label(r)))}</th>${keys.map((k) => `<td>${value(r.values[k], r.unit)}</td>`).join("")}${lead ? `<td>${times(lead[1])}</td>` : ""}</tr>`;
}).join("\n")}
</tbody></table></div>`;
};
const allRows = groups.flatMap((g) => g.rows);
const behind = allRows.filter((r) => leadOf(r)?.[1] < 0.995).length;
// Every row where the other one is ahead, the furthest behind first. Picked by the figures, not by hand.
const slower = groups.flatMap((g) => g.rows.map((r) => ({ g, r, lead: leadOf(r) }))).filter((x) => x.lead && x.lead[1] < 0.995).sort((a, b) => a.lead[1] - b.lead[1]);
if (slower.length !== behind) throw new Error("behind");
const FIRST = 8;
const gap = ({ r, lead }) => {
  const x = 1 / lead[1];
  const word = r.unit === "MB" ? "as large" : r.better === "lower" ? "as long" : "as many";
  return `${x >= 10 ? num(Math.round(x)) : x >= 1.095 ? x.toFixed(1) : x.toFixed(2)}x ${word}`;
};
const slowerTable = (list, name) => `<div class="n-scroll" data-name="${name}"><table class="n-table n-slower"><thead><tr><th scope="col">Work, and the table it is from</th><th scope="col">KalkiDB</th><th scope="col">The other one</th><th scope="col">By how much</th></tr></thead><tbody>
${list.map((x) => `<tr><th scope="row">${code(esc(label(x.r)))}<small>${esc(x.g.title)}</small></th><td>${value(x.r.values[PAIRS.find(([u, t]) => x.r.values[u] !== undefined && x.r.values[t] !== undefined)[0]], x.r.unit)}</td><td>${value(x.r.values[PAIRS.find(([u, t]) => x.r.values[u] !== undefined && x.r.values[t] !== undefined)[1]], x.r.unit)}<small>${x.lead[0]}</small></td><td>${gap(x)}</td></tr>`).join("\n")}
</tbody></table></div>`;
const behindBlock = `<section class="n-block" id="behind" aria-labelledby="n-behind">
${head("behind", "Where KalkiDB is behind", `In ${behind} of the ${allRows.length} measurements the other one is ahead: MongoDB or SQLite is faster, smaller or quicker to start. The furthest behind come first.`)}
<div class="n-card">
${slowerTable(slower.slice(0, FIRST), "The furthest behind")}
<details class="n-rest"><summary>Show the other ${slower.length - FIRST}</summary>${slowerTable(slower.slice(FIRST), "The others")}</details>
</div>
<p class="n-foot">Test conditions and notes on estimates are with each table under <a href="#all">every number</a>.</p>
</section>`;

const honest = `<p class="n-honest"><b>And where is it behind?</b> In ${behind} of ${allRows.length} measurements the other one is ahead. <a href="/numbers#behind">See all ${behind}, the furthest behind first</a></p>`;

const every = `<section class="n-block" id="all" aria-labelledby="n-every" data-every>
${head("every", "Every number", `${allRows.length} measurements in ${groups.length} tables. A dot right of the line means that KalkiDB is ahead. In ${behind} it is not, and those are here too.`)}
<div class="n-bar"><p class="n-legend"><span><i class="n-key n-dot n-kalkidb"></i>KalkiDB ahead or level</span><span><i class="n-key n-dot n-ring"></i>The other one ahead</span></p><label class="n-check" hidden><input type="checkbox" data-behind> Only where KalkiDB is behind</label></div>
<div class="n-card n-every" style="--one:${place(1).toFixed(2)}%">
<div class="n-scale" aria-hidden="true"><span></span><div>${SCALE.map((x) => `<span style="left:${place(x).toFixed(2)}%">${num(x)}x</span>`).join("")}</div></div>
${groups.map((g, i) => `${g.part !== groups[i - 1]?.part ? `${i ? "</div>\n" : ""}<div class="n-part"><h3>${g.part}</h3>\n` : ""}<details data-group="${g.id}"><summary><span>${esc(g.title)}</span><span class="n-dots" data-reveal aria-hidden="true">${g.rows.map((r) => {
  const lead = leadOf(r);
  return lead ? `<i class="${lead[1] < 0.995 ? "n-ring" : "n-kalkidb"}" style="--x:${place(lead[1]).toFixed(2)}%" title="${esc(`${label(r).replaceAll("\`", "")}: ${times(lead[1])} ${lead[0]}`)}"></i>` : "";
}).join("")}</span></summary><div class="n-open"><p>${code(esc(g.note))}</p>${table(g)}<p>${source(g.source)}</p></div></details>`).join("\n")}
</div></div>
</section>`;

const method = `<section class="n-block" id="method" aria-labelledby="n-method">
${head("method", "How to read these", "Benchmarks are easy to bend. This is what to know before you quote one.")}
<div class="n-notes">
<div><h3>Measured, or estimated</h3><p>The first figures of this page are plain measurements: both databases took turns on one machine on 29 December 2026. DocumentDB, SQLite and the fifteen questions were measured from 26 to 28 December on another machine, and KalkiDB's figures beside those were converted to it. Each block says which it has. The two ways give leads that agree within a fifth, except for the full scan.</p></div>
<div><h3>You see the gain under load</h3><p>With one connection, reads and inserts are about twice as fast, not six or seven times. Behind one Node.js process with MongoDB's driver the difference is small, because the driver is the limit.</p></div>
<div><h3>Compare inside a table</h3><p>The tables come from different machines, settings and days. The same work has different speeds in each.</p></div>
<div><h3>The settings</h3><p>In the main tests all servers confirm a write the same way. KalkiDB ran with <code>--threads 2</code>, one for each core of the server, where its default is at least 4. The clients had cores of their own on the same machine, so no network is in these times.</p></div>
<div><h3>Rounds differ</h3><p>These are medians. KalkiDB's rounds differ by up to 26%, and by 44% for writes confirmed on disk. MongoDB's differ by up to a third, and by half for full scans.</p></div>
<div><h3>It is a beta</h3><p>Nobody has run KalkiDB in production yet. Try it beside MongoDB, with data that you have a copy of.</p></div>
</div>
</section>`;

const JUMP = [["speed", "One second"], ["work", "Kinds of work"], ["queries", "Queries"], ["memory", "Memory"], ["load", "Steady load"], ["growth", "As data grows"], ["files", "File storage"], ["compatibility", "Compatibility"], ["behind", "Where it is behind"], ["all", "All"], ["method", "How to read"]];
const jump = `<nav class="n-jump" aria-label="Groups of numbers"><ul class="wrap">${JUMP.map(([id, t]) => `<li><a href="#${id}">${t}</a></li>`).join("")}</ul></nav>`;
// Without JavaScript there is nothing to draw on: the figures and tables stay, the empty drawings go.
const bare = `<noscript><style>.numbers canvas, .numbers .n-chart, .numbers .n-what, .numbers .n-tabs { display: none !important; } .numbers [data-off] { display: block; margin-top: 2.5rem; } .numbers .n-bar { min-height: 0; } .n-bare { margin-bottom: 1rem; }</style><p class="n-foot n-bare">The moving charts need JavaScript. Every figure is in the text and the tables of this page.</p></noscript>`;

const client = { whole: whole.map((q) => ({ plain: [q.plain.kalkidb, q.plain.mongodb], indexed: [q.indexed.kalkidb, q.indexed.mongodb] })), timeline, growth: { sizes: growth.sizes, measures: GROWTH } };
// Each block with the ground it lies on. pages/numbers.astro puts the first into the opening and the others into bands.
const bands = [["page", work], ["canvas", replay], ["page", squares], ["canvas", steadyBlock], ["page", growthBlock], ["canvas", filesBlock], ["page", compatBlock], ["steel", behindBlock], ["page", every], ["canvas", method]];
const html = `<!-- Made by build.mjs from docs/. Don't edit. -->
${bare}
${speedBlock}
<!--jump-->
${jump}
${bands.map(([tone, block]) => `<!--band:${tone}-->\n${block}`).join("\n")}
<!--data-->
<script type="application/json" data-numbers>${JSON.stringify(client)}</script>
`;
const out = {
  "numbers.html": html,
  "strip.html": `<!-- Made by build.mjs from docs/. Don't edit. -->\n<div class="numbers">\n${bare}\n${second("")}\n${trio}\n${homeFiles}\n${honest}\n</div>\n`,
  "numbers.json": JSON.stringify({ about: "The headline figures, made by build.mjs. For other pages of the website.", headline, compatibility: { ...compatibility, areas: undefined } }, null, 2) + "\n",
};
const stale = [];
for (const [name, content] of Object.entries(out)) {
  const path = join(here, name);
  if (process.argv.includes("--check")) {
    let now = "";
    try { now = readFileSync(path, "utf8"); } catch {}
    if (now !== content) stale.push(name);
  } else writeFileSync(path, content);
}
if (stale.length) { console.error(`Out of date: ${stale.join(", ")}. Run node website/src/numbers/build.mjs`); process.exit(1); }
console.log(`${allRows.length} measurements in ${groups.length} tables, KalkiDB behind in ${behind}`);
