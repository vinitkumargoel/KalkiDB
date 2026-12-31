"use strict";
// The page Metrics: the vital numbers, one of them drawn large, the day to choose a time from, and a chart of everything the server counts.
// How charts are drawn is in charts.js. Loaded before app.js, so nothing here runs before that has.

/** The numbers on top. `f`: the one number that it comes to, where its chart has several lines. */
const VITALS = {
  ops: { name: "Operations", f: v => reads(v) + writes(v) },
  time: { name: "Response time", f: ratio(v => v[7] + v[9], v => v[8] + v[10], 1000) },
  failed: { name: "Failed", f: v => v[17] },
  net: { name: "Network", f: v => v[11] + v[12] },
  cpu: { name: "Processor", f: processor },
  memory: { name: "Memory", f: v => v[MEMORY] * 1024 },
  conns: { name: "Connections", f: v => v[CONNS] },
};
const METRICS = { Operations: ["ops", "kinds", "docs", "failed"], Speed: ["time", "seen", "commands"], Resources: ["cpu", "memory", "net", "conns"] };
const MINUTE = 60000;

// ---- the past, and the part of it that is shown ----
/** Both that the server keeps: an hour in short steps, and a day in long ones. */
async function pollKept(which = ["hour", "day"]) {
  await Promise.all(which.map(async k => {
    const r = await own("past", { day: k === "day" }), all = points(r.v), now = Date.now(), of = all.map((v, i) => ({ t: now - (all.length - 1 - i) * r.step * 1000, v }));
    if (k === "day") D.past.day = D.past.day6 = of; else D.past.hour = D.past.hour15 = of;
  }));
}
/** The points of the same length of time before this one, or none if the server did not keep all of it. */
function beforeOf(start, end) {
  const from = 2 * start - end, all = [D.past.hour, D.past.day].find(a => a?.[0]?.t <= from + 5000);
  return all ? all.filter(p => p.t >= from && p.t < start) : [];
}
/** All that is kept, for the strip with the day. */
const keptOf = () => { const day = D.past.day || [], hour = D.past.hour || []; return day.length > 60 ? [...day, ...hour.filter(p => p.t > day.at(-1).t)] : hour };
const windowText = () => {
  const { start, end, step } = frameOf(CHARTS.ops), days = new Date(start).toDateString() !== new Date(end).toDateString(), exact = end - start < 10 * MINUTE, at = t => `${days ? new Date(t).toLocaleDateString("en-GB", { day: "numeric", month: "short" }) + ", " : ""}${clock(t, exact ? "live" : "")}`;
  return `<b>${at(start)} – ${at(end)}</b> <span>${step === 1 ? "each second" : step === 5 ? "every 5 seconds" : "every minute"}</span>`;
};
function zoomTo(from, to, final = true) {
  const all = keptOf(), first = all[0]?.t, last = all.at(-1)?.t;
  if (!all.length) return;
  // no shorter than what makes a line
  const least = from >= (D.past.hour?.[0]?.t ?? 0) ? MINUTE : 10 * MINUTE;
  let long = Math.min(last - first, Math.max(least, to - from)), a = Math.max(first, Math.min(last - long, from - (long - (to - from)) / 2));
  S.zoom = [a, a + long];
  if (final) redraw(); else showMetrics();
}
const drawStrip = () => { const s = $("#strip svg"); if (s) strip(s) };
const redraw = focus => { draw(); drawStrip(); if (focus) $(focus)?.focus({ preventScroll: true }) };

// ---- what needs a look ----
/** What is wrong in the time that is shown: for which number, how it is called there, and a sentence. */
function troubles() {
  const { seen } = frameOf(CHARTS.ops), o = [], mean = f => meanOf(f, seen), cpu = mean(processor), docs = mean(v => v[14]), looked = mean(v => v[15]), failed = mean(v => v[17]), all = mean(v => reads(v) + writes(v) + v[5]), conns = mean(v => v[CONNS]), disk = D.disk && 100 * D.disk.fsUsedSize / D.disk.fsTotalSize;
  if (cpu > 85) o.push(["cpu", "High", `<b>The processor is busy.</b> The database took ${percent(cpu)} of all cores on average. <a href="#slow-queries">Slow queries</a> shows what takes long.`]);
  if (failed > 0.05 && failed > 0.05 * all) o.push(["failed", "Many", `<b>${percent(100 * failed / all)} of all commands failed.</b> The log on the page <a href="#server">Server</a> may say why.`]);
  if (looked > 1000 && looked > 100 * docs) o.push(["seen", "High", `<b>Queries look at ${docs > 0.01 ? `${num(looked / docs)} documents for each one that they return` : "many documents and return none"}.</b> An index is probably missing: see <a href="#slow-queries">Slow queries</a>.`]);
  if (D.now && conns > 0.8 * Number(D.now.most)) o.push(["conns", "Near limit", `<b>Connections are running out.</b> ${num(conns)} of ${num(D.now.most)} were open on average.`]);
  if (disk > 90) o.push(["disk", "Nearly full", `<b>The disk is ${num(disk)}% full.</b> ${size(D.disk.fsTotalSize - D.disk.fsUsedSize)} are left.`]);
  return o;
}
const troubleList = () => troubles().map(t => alert(t[2], "warn")).join("");

// ---- the vital numbers ----
function vital(k) {
  const { f } = VITALS[k], c = CHARTS[k], { seen, live, start, end } = frameOf(CHARTS.ops), s = sumUp(f, seen), v = live ? s.now : s.mean, old = meanOf(f, beforeOf(start, end)), up = old > 0 && s.mean !== null ? 100 * (s.mean / old - 1) : null, bad = troubles().find(t => t[0] === k);
  const change = up === null ? "" : `<span class="change" title="On average, compared to the same time before: ${c.fmt(old)}">${Math.abs(up) < 1 ? "" : `<svg class="i" viewBox="0 0 16 16" aria-hidden="true"><path d="${up > 0 ? "M4.5 11.5l7-7M6 4.5h5.5V10" : "M4.5 4.5l7 7M11.5 6v5.5H6"}"/></svg>`}${Math.abs(up) < 1 ? "Steady" : up > 999 ? "10× or more" : `${num(Math.abs(up))}%<span class="hidden"> ${up > 0 ? "more" : "less"} than before</span>`}</span>`;
  return `<span class="name">${VITALS[k].name}${bad ? state("warn", bad[1]) : ""}</span><b>${v === null ? "–" : c.fmt(v)}</b><span class="about"><span>${s.high ? `Peak ${c.fmt(s.high.y)}` : "None in this time"}</span>${change}</span>${trend(f, seen)}`;
}
/** A small line without axes. */
function trend(f, seen) {
  const all = thin([f], seen, 48).all.map(p => p.y[0] ?? 0), most = Math.max(...all, 1e-9), n = all.length - 1, at = all.map((y, i) => `${(100 * i / n).toFixed(1)} ${(30 - 26 * y / most).toFixed(1)}`).join("L");
  return n < 2 ? '<svg class="trend" aria-hidden="true"></svg>' : `<svg class="trend" viewBox="0 0 100 32" preserveAspectRatio="none" aria-hidden="true"><path d="M0 32L${at}L100 32Z"/><path d="M${at}"/></svg>`;
}

// ---- the strip with all that is kept, to choose a time from ----
function strip(svg) {
  const all = keptOf(), W = svg.clientWidth, H = svg.clientHeight, B = H - 20;
  if (!W) return;
  if (all.length < 3) { svg.innerHTML = ""; svg.plot = null; return }
  const first = all[0].t, last = all.at(-1).t, { f } = VITALS[S.vital], { all: some } = thin([f], all, W / 3), most = Math.max(...some.map(p => p.y[0] ?? 0), 1e-9), x = t => W * (t - first) / (last - first), { start, end } = frameOf(CHARTS.ops), a = Math.max(0, x(start)), b = Math.max(a + 3, Math.min(W, x(end)));
  const line = some.map(p => `${x(p.t).toFixed(1)} ${(B - (B - 6) * (p.y[0] ?? 0) / most).toFixed(1)}`).join("L"), times = moments(first, last, W / 90), area = `M0 ${B}L${line}L${W} ${B}Z`;
  svg.innerHTML = `<clipPath id="chosen"><rect x="${a}" width="${b - a}" height="${B}"/></clipPath><path d="${area}" fill="var(--muted)" fill-opacity=".22"/><path d="${area}" fill="var(--c0)" fill-opacity=".45" clip-path="url(#chosen)"/><path d="M0 ${B + .5}H${W}" stroke="var(--edge)"/>`
    + times.all.map(t => { const px = x(t); return px < 20 || px > W - 20 ? "" : `<text x="${px.toFixed(1)}" y="${H - 3}" text-anchor="middle">${clock(t, times.fine ? "live" : "")}</text>` }).join("")
    + `<rect class="chosen" x="${a}" y=".5" width="${b - a}" height="${B}" rx="3" fill="var(--c0)" fill-opacity=".08" stroke="var(--c0)"/>` + [a, b].map(p => `<rect class="grip" x="${Math.max(0, Math.min(W - 7, p - 3.5))}" y="${B / 2 - 9}" width="7" height="18" rx="3.5" fill="var(--card)" stroke="var(--c0)"/>`).join("");
  svg.plot = { first, last, x, a, b, W, start, end, time: px => first + (last - first) * px / W };
}
/** Moves and changes the chosen time with the keyboard. */
function stripKey(e) {
  const p = e.target.plot, long = p && p.end - p.start, by = { ArrowLeft: [-.25, -.25], ArrowRight: [.25, .25], ArrowUp: [.25, -.25], ArrowDown: [-.5, .5], "+": [.25, -.25], "-": [-.5, .5] }[e.key];
  if (!p || !by) return;
  e.preventDefault();
  zoomTo(p.start + by[0] * long, p.end + by[1] * long, false);
  sayWindow();
}
/** The controls say what is shown while it changes, without being drawn anew. */
const sayWindow = () => { put("window", windowText()); const z = $("#unzoom"); if (z) z.hidden = !S.zoom; $$("[data-act=span]").forEach(b => b.setAttribute("aria-pressed", !S.zoom && b.dataset.arg === S.range)); const h = $("[data-act=hold]"); if (h) h.hidden = S.range !== "live" || !!S.zoom; const c = $(".compare"); if (c) { $("input", c).disabled = !comparable(); c.lastChild.textContent = `Compare with ${beforeName()}` } };

// ---- dragging: over a chart it chooses a time, on the strip it moves, widens or chooses one ----
let drag = null;
addEventListener("pointerdown", e => {
  const s = e.target.closest?.("#strip svg"), box = e.target.closest?.("[data-pick]") ? null : e.target.closest?.(".metrics .draw, dialog .draw")?.closest(".chart");
  if (e.button || !(s?.plot || box?.plot?.mean?.length && e.pointerType !== "touch")) return;
  const svg = s || $(".draw svg", box), left = svg.getBoundingClientRect().left, px = e.clientX - left;
  if (s) { const { a, b, start, end } = s.plot, what = Math.abs(px - a) < 9 ? "start" : Math.abs(px - b) < 9 ? "end" : px > a && px < b && b - a < s.plot.W - 2 ? "move" : "new"; drag = { s, left, px, what, start, end, plot: s.plot } }
  else if (px >= box.plot.L - 4) drag = { box, left, px: Math.max(box.plot.L, px) };
  if (drag) { e.preventDefault(); if (s) svg.focus({ preventScroll: true }) }
});
addEventListener("pointermove", e => {
  if (!drag) return;
  const px = e.clientX - drag.left, { s, box, plot: p } = drag;
  if (Math.abs(px - drag.px) > 4) drag.on = true;
  if (!drag.on) return;
  if (box) {
    const { L, R, T, B } = box.plot, to = Math.max(L, Math.min(R, px)), [a, b] = [drag.px, to].sort((a, b) => a - b);
    box.drag = true; drag.to = to;
    $(".sel", box).setAttribute("d", `M${a} ${T}H${b}V${B}H${a}Z`);
  } else {
    const by = p.time(px) - p.time(drag.px), at = Math.max(p.first, Math.min(p.last, p.time(px)));
    if (drag.what === "move") zoomTo(drag.start + by, drag.end + by, false);
    else { const other = drag.what === "start" ? drag.end : drag.what === "end" ? drag.start : p.time(drag.px); zoomTo(Math.min(at, other), Math.max(at, other), false) }
    sayWindow();
  }
});
const drop = e => {
  if (!drag) return;
  const { box, s, px, to, on, what, plot: p } = drag;
  drag = null;
  if (box) { box.drag = false; if (on && Math.abs(to - px) > 8 && e.type === "pointerup") { const { start, end, L, R } = box.plot, t = q => start + (end - start) * (q - L) / (R - L); zoomTo(...[t(px), t(to)].sort((a, b) => a - b), false); sayWindow() } else chart(box) }
  else if (!on && what === "new") { const half = (p.end - p.start) / 2, t = p.time(px); zoomTo(t - half, t + half, false); sayWindow() } // a click: the same length of time, there
};
addEventListener("pointerup", drop); addEventListener("pointercancel", drop);
addEventListener("dblclick", e => { if (S.zoom && e.target.closest?.(".metrics .draw, #strip")) act("unzoom") });
addEventListener("keydown", e => {
  if (e.key === "Escape" && S.zoom && where() === "metrics" && !dlg.open) return act("unzoom");
  if (e.target.matches?.("#strip svg")) return stripKey(e);
  // the arrow keys move from point to point, as the pointer does
  const box = e.target.matches?.(".draw svg[tabindex]") && e.target.closest(".chart"), by = { ArrowLeft: -1, ArrowRight: 1 }[e.key];
  if (!box?.plot?.mean?.length || !by) return;
  e.preventDefault();
  const { mean, x } = box.plot, i = box.over == null ? by < 0 ? mean.length : mean.length - 2 : mean.reduce((a, p, j) => Math.abs(x(p.t) - box.over) < Math.abs(x(mean[a].t) - box.over) ? j : a, 0);
  hover(box, x(mean[Math.max(0, Math.min(mean.length - 1, i + by))].t));
});
addEventListener("resize", drawStrip);
addEventListener("focusout", e => { const box = e.target.matches?.(".draw svg[tabindex]") && e.target.closest(".chart"); if (box?.plot) hover(box, null) });

// ---- the disk ----
/** How much room everything takes. */
async function loadSizes() {
  const all = await may(look("admin", { listDatabases: 1 })), name = all?.databases.reduce((a, b) => Number(b.sizeOnDisk) > Number(a.sizeOnDisk) ? b : a, { sizeOnDisk: 0 }).name; // (one that has nothing yet doesn't know the disk)
  D.sizes = all?.databases || null; D.used = all?.totalSize;
  const disk = name ? await may(look(name, { dbStats: 1 })) : null;
  D.disk = Number(disk?.fsTotalSize) ? disk : null;
}
function diskFacts() {
  const d = D.disk;
  if (!d) return '<p class="help">Not known: there is no data yet, or your user may not see it.</p>';
  const all = Number(d.fsTotalSize), used = Number(d.fsUsedSize), own = Math.min(used, Number(D.used) || 0), share = n => 100 * n / all, part = (cls, name, n) => `<tr><td><i class="${cls}"></i>${name}</td><td class="n"><b>${size(n)}</b></td><td class="n">${num(share(n), share(n) < 10 ? 1 : 0)}%</td></tr>`;
  return `<div class="amount"><b>${size(all - used)}</b><span class="help">free of ${size(all)}</span></div><div class="parts" aria-hidden="true"><span class="c0" data-width="${own ? Math.max(.6, share(own)) : 0}"></span><span class="other" data-width="${share(used - own)}"></span></div><div class="stats"><table><tbody>${part("c0", "Databases", own)}${part("other", "Everything else", used - own)}${part("free", "Free", all - used)}</tbody></table></div>`;
}
function sizeBars() {
  const all = (D.sizes || []).filter(d => Number(d.sizeOnDisk)).sort((a, b) => Number(b.sizeOnDisk) - Number(a.sizeOnDisk)), most = Math.max(1, ...all.map(d => Number(d.sizeOnDisk)));
  return all.length ? `<div class="bars">${all.slice(0, 6).map(d => `<div><span class="cut" title="${esc(d.name)}">${esc(d.name)}</span><span>${bar(100 * Number(d.sizeOnDisk) / most)}</span><span class="n">${size(d.sizeOnDisk)}</span></div>`).join("")}</div>${all.length > 6 ? `<p class="help">And ${num(all.length - 6)} smaller ones.</p>` : ""}` : '<p class="help">There is nothing to show yet.</p>';
}

// ---- the page ----
const GROW = '<svg class="s" viewBox="0 0 24 24" aria-hidden="true"><path d="M14.5 4H20v5.5M20 4l-6.5 6.5M9.5 20H4v-5.5M4 20l6.5-6.5"/></svg>';
const grow = k => `<button type="button" class="only small bare" data-act="grow" data-arg="${k}" aria-label="Enlarge: ${CHARTS[k].title}" title="Enlarge">${GROW}</button>`;
const chartCard = k => `<section class="plot"><div class="over"><h3>${CHARTS[k].title}</h3>${grow(k)}</div>${drawing(k, undefined, true)}</section>`;
const STRIP = '<div class="day"><div class="over"><span>All that is kept</span><span>Drag here or on a chart to choose a time</span></div><div id="strip"><svg role="application" tabindex="0" aria-label="The time that is shown. The arrow keys left and right move it, up and down change its length."></svg></div></div>';
/** What the time that is shown can be compared to, in words. */
const beforeName = () => S.zoom ? "the time before" : { live: "the 2 minutes before", hour15: "the 15 minutes before", hour: "the hour before", day6: "the 6 hours before", day: "the day before" }[S.range];
const comparable = () => { const { start, end } = frameOf(CHARTS.ops); return beforeOf(start, end).length > 2 };
function metricsPage() {
  const k = S.vital, live = S.range === "live" && !S.zoom, c = CHARTS[k];
  return `<div class="metrics">${head("Metrics", "What the server does, and what it takes. It keeps the last day in memory.", btn("savemetrics", "Download CSV"))}
<div class="controls"><div class="seg" role="group" aria-label="Time range">${Object.entries(RANGES).map(([r, [name]]) => `<button type="button" data-act="span" data-arg="${r}" aria-pressed="${!S.zoom && S.range === r}">${r === "live" ? '<i class="dot"></i>' : ""}${name}</button>`).join("")}</div>
<button type="button" data-act="hold" ${live ? "" : "hidden"}>${S.paused ? "Resume" : "Pause"}</button><button type="button" id="unzoom" data-act="unzoom" ${S.zoom ? "" : "hidden"}>${sign("close")}Back to ${RANGES[S.range][0].toLowerCase()}</button>
<span id="window" class="window">${windowText()}</span><label class="compare" ${comparable() ? "" : 'title="The server has not kept what was before this"'}><input type="checkbox" role="switch" data-change="compare" ${S.compare ? "checked" : ""} ${comparable() ? "" : "disabled"}>Compare with ${beforeName()}</label></div>
<div id="troubles">${troubleList()}</div>
<section class="lead"><div class="vitals" role="group" aria-label="What the large chart shows">${Object.keys(VITALS).map(v => `<button type="button" data-act="vital" data-arg="${v}" aria-pressed="${v === k}" id="v-${v}">${vital(v)}</button>`).join("")}</div>
<div class="stage"><div class="over"><div><h2>${c.title}</h2><p class="help">${c.help}</p></div>${grow(k)}</div>${drawing(k, undefined, true, STRIP + '<div class="stats"></div>')}</div></section>
${Object.entries(METRICS).map(([t, all]) => { const rest = all.filter(x => x !== k); return `<h2 class="group">${t}</h2><div class="grid of${rest.length}">${rest.map(chartCard).join("")}</div>` }).join("")}
<h2 class="group">Storage</h2><div class="grid of2"><section><h3>Disk</h3>${diskFacts()}</section><section><h3>Size of the databases</h3>${sizeBars()}</section></div></div>`;
}
/** Brings what changes up to date. */
function showMetrics() {
  if (S.paused && S.range === "live" && !S.zoom) return;
  for (const k in VITALS) put("v-" + k, vital(k));
  put("troubles", troubleList()); put("window", windowText());
  $$(".chart").forEach(chart);
  drawStrip();
}
const METRICS_PAGE = {
  load: async () => { S.vital ??= "ops"; S.solo ??= {}; const past = Promise.all([pollPast(), pollKept()]); await Promise.all([past, pollNow(past), loadSizes()]); setTimeout(drawStrip) },
  html: metricsPage,
  tick: n => [...S.paused && S.range === "live" ? [] : [pollNow()], ...n % 5 ? [] : [pollKept(n % 60 ? ["hour"] : undefined)]],
  show: showMetrics,
};
/** What the charts show, as a file for a spreadsheet. */
function saveMetrics() {
  const all = Object.entries(CHARTS).filter(([, c]) => !c.data && !c.dots).flatMap(([k, c]) => c.lines.map((f, i) => [`${c.title}: ${c.names[i]}${k === "time" ? " (ms)" : c.bytes ? " (bytes)" : c.most ? " (%)" : ""}`, f]));
  const rows = frameOf(CHARTS.ops).seen.map(p => [new Date(p.t).toISOString(), ...all.map(([, f]) => { const v = f(p.v); return v === null ? "" : +v.toFixed(3) })]);
  saveAs(new Blob([[["Time", ...all.map(a => `"${a[0]}"`)], ...rows].map(r => r.join(",")).join("\n") + "\n"], { type: "text/csv" }), `kalkidb-metrics-${new Date().toISOString().slice(0, 16).replace(":", "-")}.csv`);
}
const saveAs = (blob, name) => { const a = document.createElement("a"); a.href = URL.createObjectURL(blob); a.download = name; a.click(); setTimeout(() => URL.revokeObjectURL(a.href), 60000) };
/** One chart over the whole window, with its numbers as a table too. */
function growChart(k) {
  const c = CHARTS[k], { all } = thin(c.lines, frameOf(c).seen, 120), exact = frameOf(c).seconds;
  dlg.className = "large";
  dlg.innerHTML = `<div class="over"><div><h2>${c.title}</h2><p class="help">${c.help} <span class="window">${windowText()}</span></p></div>${btn("cancel", "Close", "small")}</div>${drawing(k, undefined, true, '<div class="stats"></div>')}<details><summary>All values</summary>${table(["Time", ...c.names.map(n => ">" + n)], [...all].reverse().map(p => `<tr><td>${clock(p.t, exact ? "live" : "")}</td>${p.y.map(y => `<td class="n">${y === null ? "–" : c.fmt(y)}</td>`).join("")}</tr>`))}</details>`;
  dlg.showModal(); finish(dlg);
}
const METRICS_ACTS = {
  savemetrics: saveMetrics,
  span: a => { S.range = a; S.zoom = null; S.paused = false; redraw(`[data-act=span][data-arg=${a}]`); showMetrics() },
  hold: () => { S.paused = !S.paused; redraw("[data-act=hold]") },
  unzoom: () => { S.zoom = null; redraw(`[data-act=span][data-arg=${S.range}]`); showMetrics() },
  compare: () => { S.compare = !S.compare; redraw("[data-change=compare]"); showMetrics() },
  vital: a => { S.vital = a; redraw("#v-" + a); showMetrics() },
  solo: a => { const [k, i] = a.split(":"); S.solo[k] = S.solo[k] === +i ? null : +i; $$(`.chart[data-chart=${k}]`).forEach(chart); $(`${dlg.open ? "dialog " : ""}[data-act=solo][data-arg="${a}"]`)?.focus({ preventScroll: true }) },
  grow: growChart,
};
