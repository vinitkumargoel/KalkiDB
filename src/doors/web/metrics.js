"use strict";
// The page Metrics.

// ---- the choice of a time range, for all pages with charts of the server ----
const ranges = () => `<div class="seg" role="group" aria-label="Time range">${Object.entries(RANGES).map(([k, r]) => `<button type="button" data-act="range" data-arg="${k}" aria-pressed="${S.range === k}">${r[0]}</button>`).join("")}</div>${S.range === "live" ? btn("pause", S.paused ? "Resume" : "Pause") : ""}`;
/** When the past of the chosen range has a new point. */
const pastDue = n => S.range !== "live" && n % RANGES[S.range][2] === 0 ? [pollPast()] : [];
const drawCharts = () => { if (!S.paused || S.range !== "live") $$(".chart").forEach(chart) };

// ---- metrics ----
const METRICS = [["Operations", ["ops", "kinds", "docs", "commands"]], ["Speed", ["time", "seen"]], ["Network", ["net", "conns"]], ["Machine", ["cpu", "memory"]]];
/** How much room everything takes. */
async function loadSizes() {
  const all = await may(look("admin", { listDatabases: 1 })), name = all?.databases.reduce((a, b) => Number(b.sizeOnDisk) > Number(a.sizeOnDisk) ? b : a, { sizeOnDisk: 0 }).name; // (one that has nothing yet doesn't know the disk)
  D.sizes = all?.databases || null; D.used = all?.totalSize;
  const disk = name ? await may(look(name, { dbStats: 1 })) : null;
  D.disk = Number(disk?.fsTotalSize) ? disk : null;
}
const diskFacts = () => { const d = D.disk, full = d && 100 * Number(d.fsUsedSize) / Number(d.fsTotalSize); return !d ? '<p class="help">Not known: there is no data yet, or your user may not see it.</p>' : `<div class="amount"><b>${size(d.fsTotalSize - d.fsUsedSize)}</b><span class="help">free of ${size(d.fsTotalSize)}</span></div>${meter(full)}<p class="help">${num(full)}% of the disk is in use, ${D.used == null ? "" : `${size(D.used)} of it by the database`}.</p>` };
function sizeBars() {
  const all = [...D.sizes || []].sort((a, b) => Number(b.sizeOnDisk) - Number(a.sizeOnDisk)), most = Math.max(1, ...all.map(d => Number(d.sizeOnDisk)));
  return all.length ? `<div class="bars">${all.slice(0, 8).map(d => `<div><span class="cut" title="${esc(d.name)}">${esc(d.name)}</span><span>${bar(100 * Number(d.sizeOnDisk) / most)}</span><span class="n">${size(d.sizeOnDisk)}</span></div>`).join("")}</div>${all.length > 8 ? `<p class="help">And ${num(all.length - 8)} smaller ones.</p>` : ""}` : '<p class="help">There is nothing to show yet.</p>';
}
const METRICS_PAGE = {
  load: async () => { const past = pollPast(); await Promise.all([past, pollNow(past), loadSizes()]) },
  html: () => head("Metrics", "What the server does, and what it takes. It keeps a day of this in memory.", ranges() + btn("savemetrics", "Download CSV"))
    + METRICS.map(([t, all]) => `<h2 class="group">${t}</h2><div class="charts">${all.map(k => plot(k, undefined, true)).join("")}</div>`).join("")
    + `<h2 class="group">Storage</h2><div class="charts"><section><h2>Disk</h2>${diskFacts()}</section><section><h2>Size of the databases</h2>${sizeBars()}</section></div>`,
  tick: n => [...S.paused ? [] : [pollNow()], ...pastDue(n)],
  show: drawCharts,
};
/** What the charts show, as a file for a spreadsheet. */
function saveMetrics() {
  const all = Object.entries(CHARTS).filter(([, c]) => !c.data && !c.dots).flatMap(([k, c]) => c.lines.map((f, i) => [`${c.title}: ${c.names[i]}${k === "time" ? " (ms)" : c.bytes ? " (bytes)" : c.most ? " (%)" : ""}`, f]));
  const from = Date.now() - RANGES[S.range][1] * 1000, rows = seriesOf(CHARTS.ops, S.range).filter(p => p.t >= from).map(p => [new Date(p.t).toISOString(), ...all.map(([, f]) => { const v = f(p.v); return v === null ? "" : +v.toFixed(3) })]);
  saveAs(new Blob([[["Time", ...all.map(a => `"${a[0]}"`)], ...rows].map(r => r.join(",")).join("\n") + "\n"], { type: "text/csv" }), `kalkidb-metrics-${new Date().toISOString().slice(0, 16).replace(":", "-")}.csv`);
}
const saveAs = (blob, name) => { const a = document.createElement("a"); a.href = URL.createObjectURL(blob); a.download = name; a.click(); setTimeout(() => URL.revokeObjectURL(a.href), 60000) };

V.metrics = METRICS_PAGE;
Object.assign(ACT, { savemetrics: saveMetrics });
