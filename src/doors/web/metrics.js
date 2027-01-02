"use strict";
// The page Metrics: the vital numbers, one of them drawn large, the day to choose a time from, and a chart of everything else the server counts.
// How charts are drawn is in charts.js. Loaded before app.js, so nothing here runs before that has.

// ---- the choice of a time range, for all pages with charts of the server ----
/** Its name, short on a phone. */
const rangeName = ([name, , , brief]) => brief ? `<span class="r-far">${name}</span><span class="r-near" aria-hidden="true">${brief}</span>` : name;
const ranges = () => `<div class="seg" role="group" aria-label="Time range">${Object.entries(RANGES).map(([k, r]) => `<button type="button" data-act="range" data-arg="${k}" aria-pressed="${S.range === k}" aria-label="${r[0]}">${rangeName(r)}</button>`).join("")}</div>${S.range === "live" ? btn("pause", S.paused ? "Resume" : "Pause") : ""}`;
/** When the past of the chosen range has a new point. */
const pastDue = n => S.range !== "live" && n % RANGES[S.range][2] === 0 ? [pollPast()] : [];
const drawCharts = () => { if (!S.paused || S.range !== "live") $$(".chart").forEach(chart) };

// ---- the numbers on top, and the charts below ----
/** The numbers on top. `f`: the one number that it comes to, where its chart has several lines. */
const VITALS = {
  ops: { name: "Operations", f: v => reads(v) + writes(v) },
  time: { name: "Average response", f: ratio(v => v[7] + v[9], v => v[8] + v[10], 1000) },
  failed: { name: "Failed", f: v => v[17] },
  net: { name: "Network", f: v => v[11] + v[12] },
  cpu: { name: "Processor", f: processor },
  memory: { name: "Memory", f: v => v[MEMORY] * 1024 },
  conns: { name: "Connections", f: v => v[CONNS] },
};
const METRICS = { Operations: ["ops", "kinds", "docs", "failed"], Speed: ["time", "seen", "commands"], Resources: ["cpu", "memory", "net", "conns"] };
const MINUTE = 60000;

// ---- the past, and the part of it that is shown ----
/** All that the server keeps: an hour in short steps, a day in longer ones, and a month in quarters of an hour. */
async function pollKept(which = ["hour", "day", "month"]) {
  await Promise.all(which.map(async k => {
    const of = pastOf(await own("past", tierOf(k)));
    if (k === "month") D.past.month = D.past.week = of; else if (k === "day") D.past.day = D.past.day6 = of; else D.past.hour = D.past.hour15 = of;
  }));
}
/** The points of the same length of time before this one, or none if the server did not keep all of it. */
function beforeOf(start, end) {
  const from = 2 * start - end, all = [D.past.hour, D.past.day, D.past.month].find(a => a?.[0]?.t <= from + 5000);
  return all ? all.filter(p => p.t >= from && p.t < start) : [];
}
/** A long time, with what came after it in shorter steps. */
const joinTimes = (long, short) => long.length && !(long[0].t > short[0]?.t - 60000) ? [...long, ...short.filter(p => p.t > long.at(-1).t)] : short;
/** All that the strip shows: the last day, or the month when a week or more was chosen. */
const keptOf = () => { const day = joinTimes(D.past.day || [], D.past.hour || []); return FAR.test(S.range) ? joinTimes(D.past.month || [], day) : day };
const windowText = () => {
  const { start, end, step } = frameOf(CHARTS.ops), days = new Date(start).toDateString() !== new Date(end).toDateString(), exact = end - start < 10 * MINUTE, at = t => `${days ? new Date(t).toLocaleDateString("en-GB", { day: "numeric", month: "short" }) + ", " : ""}${clock(t, exact ? "live" : "")}`;
  return `<b>${at(start)} – ${at(end)}</b> <span>${step === 1 ? "5-second averages, updated every second" : step === 5 ? "every 5 s" : step === 60 ? "every minute" : "every 15 minutes"}</span>`;
};
function zoomTo(from, to, final = true) {
  const all = keptOf(), first = all[0]?.t, last = all.at(-1)?.t;
  if (!all.length) return;
  // no shorter than what makes a line
  const least = from >= (D.past.hour?.[0]?.t ?? 0) ? MINUTE : 10 * MINUTE;
  let long = Math.min(last - first, Math.max(least, to - from)), a = Math.max(first, Math.min(last - long, from - (long - (to - from)) / 2));
  S.zoom = [a, a + long];
  if (final === null) return; // the page is about to be drawn
  if (final) redraw(); else showMetrics();
}
/** The chosen time stands in the address, so that other pages can lead to a moment, and that it can be sent to others. */
let metricsAt = "";
/** A menu that leads to the same time on the other pages. `but`: the one where it stands. */
const sameTime = (from, to, but) => menuBtn([["metrics", "Metrics"], ["logs", "Logs"], ["slow-queries", "Slow queries"]].filter(([k]) => k !== but).map(([k, text]) => ({ text, act: "sametime", arg: `${k}/?from=${Math.round(from)}&to=${Math.round(to)}` })), { text: `Same time in${sign("down")}`, cls: "small", right: false });
function readTime() {
  if (location.hash === metricsAt) return;
  const p = new URLSearchParams(location.hash.split("/?")[1] || ""), a = +p.get("from"), b = +p.get("to"), name = p.get("range");
  metricsAt = location.hash;
  if (Object.hasOwn(RANGES, name || "")) S.range = name;
  S.zoom = null; METRICS_NEAR.of = "";
  if (!(a > 0 && b > a)) return;
  // the strip below has to reach back to it
  if (Date.now() - a > 864e5 && !FAR.test(S.range)) S.range = "month";
  zoomTo(a, Math.min(b, Date.now()), null);
  S.zoom ??= [a, b]; // a server that has just started has counted nothing yet, but its log may have something
  METRICS_NEAR.asked = [S.zoom, [a, b]];
}
/** The chosen time. One that another page asked for stays as it was asked for, although the charts may end a few seconds before it. */
const timeNow = () => S.zoom && METRICS_NEAR.asked[0] === S.zoom ? METRICS_NEAR.asked[1] : S.zoom;
function writeTime() {
  if (where() !== "metrics") return;
  const to = S.zoom ? `/?${S.range === "live" ? "" : `range=${S.range}&`}from=${Math.round(timeNow()[0])}&to=${Math.round(timeNow()[1])}` : S.range === "live" ? "" : `/?range=${S.range}`;
  if (location.hash !== `#metrics${to}`) history.replaceState(null, "", metricsAt = `#metrics${to}`);
}

// ---- what else happened in the chosen time ----
/** `of`: the time it is about; `log`, `slow`: what was found, or null where it may not be seen; `asked`: the time in the charts, and the one that
 *  another page asked for. */
const METRICS_NEAR = { of: "", busy: false, log: null, slow: null, asked: [] };
const NEAR_MOST = 6 * 36e5;
let nearTimer = 0;
/** Asks the log and the list of slow queries about the chosen time, once it stays the same for a moment. */
function seekNear() {
  const n = METRICS_NEAR, key = S.zoom ? timeNow().map(Math.round).join(":") : "";
  if (key === n.of) return;
  clearTimeout(nearTimer);
  Object.assign(n, { of: key, busy: !!key, log: null, slow: null }); put("m-near", nearHtml());
  if (!key) return;
  const [a, b] = timeNow();
  nearTimer = setTimeout(async () => {
    const [log, slow] = await Promise.all([b - a > NEAR_MOST ? "long" : may(logBetween(a, b)), may(loadSlow().then(() => true))]).catch(() => [null, null]);
    if (n.of !== key) return;
    Object.assign(n, { busy: false, log, slow: slow && D.each.filter(o => o.t >= a && o.t <= b) });
    put("m-near", nearHtml());
  }, 250);
}
/** The errors and the starts that the log has of a time, alike errors together. */
async function logBetween(a, b) {
  const r = await fetch("/api/logs", { method: "POST", headers: { "Content-Type": "application/bson" }, body: encode({ from: new Date(a), to: new Date(b) }) });
  if (!r.ok) throw new Refused(await r.text(), r.status === 403 ? 13 : r.status);
  const errors = new Map(), starts = [];
  for (const line of (await r.text()).split("\n")) {
    let l; try { l = JSON.parse(line) } catch { continue }
    const t = +new Date(l.t.$date);
    if (t < a || t > b) continue;
    if (l.id === 70001 && l.attr?.pid) { starts.push(t); continue }
    if (!(l.id === 70010 || l.id === 70011 || /[EF]/.test(l.s))) continue;
    const text = l.attr?.errMsg || l.msg, x = errors.get(text) || { text, n: 0, who: l.attr?.appName || "" };
    x.n++; errors.set(text, x);
  }
  return { errors: [...errors.values()].sort((x, y) => y.n - x.n), starts: [...new Set(starts)] };
}
function nearHtml() {
  const n = METRICS_NEAR;
  if (!n.of || !S.zoom) return "";
  const [a, b] = timeNow(), time = `from=${Math.round(a)}&to=${Math.round(b)}`, part = (title, count, rows, none, href, more) => `<div><div class="m-nearhead"><h3>${title}</h3>${count ? `<span>${num(count)}</span>` : ""}<a class="more" href="${href}">${more}</a></div>${n.busy ? soon() : rows.length ? `<ol>${rows.slice(0, 3).join("")}</ol>${rows.length > 3 ? `<p class="help">And ${many(rows.length - 3, "other kind")}.</p>` : ""}` : `<p class="help">${none}</p>`}</div>`;
  const of = new Map(); for (const o of n.slow || []) { const x = of.get(o.g) || { g: o.g, n: 0, sum: 0 }; x.n++; x.sum += o.y; of.set(o.g, x) }
  const slow = [...of.values()].sort((a, b) => b.sum - a.sum), log = n.log, errors = log?.errors || [];
  return `<section class="m-near"><div class="head"><div><h2>What happened in this time</h2>${log?.starts?.length ? `<p>${state("info", `The server started at ${log.starts.map(t => clock(t, "live")).join(", ")}`)}</p>` : ""}</div></div><div class="m-nearby">${part("Slow queries", n.slow?.length, slow.map(x => `<li><a href="#slow-queries/${x.g.id}"><span class="cut"><b>${esc(x.g.what)} ${esc(x.g.ns)}</b> <code>${esc(x.g.text)}</code></span><span>${num(x.n)} ×</span><span>${took(1000 * x.sum)}</span></a></li>`), n.slow ? "None of the last 200 slow operations ran then." : "Your user may not see them.", `#slow-queries/?${time}`, "Open in Slow queries")}
${part("Errors", errors.reduce((a, x) => a + x.n, 0), errors.map(x => `<li><a href="#logs/?kind=failed&text=${encodeURIComponent(x.text.slice(0, 80))}&${time}"><span class="cut" title="${esc(x.text)}"><b>${esc(x.text)}</b> ${esc(x.who)}</span><span>${num(x.n)} ×</span></a></li>`), log === "long" ? "For more than 6 hours, look in the log itself." : log ? "The log has none." : "There are no log files, or your user may not see them.", `#logs/?${time}`, "Open in Logs")}</div></section>`;
}
const drawStrip = () => { const s = $("#strip svg"); if (s) strip(s) };
/** Says something to screen readers. */
const tell = t => { const e = $(dlg.open ? "dialog .told" : ".metrics .told"); if (e) e.textContent = t };
const TOLD = '<div class="told hidden" aria-live="polite"></div>';
const redraw = focus => { draw(); drawStrip(); writeTime(); seekNear(); if (focus) $(focus)?.focus({ preventScroll: true }) };

// ---- what needs a look ----
/** What was wrong in the time that is shown, in its worst minutes and not on average, which would hide them: for which number, how it is
 *  called there, a sentence, and those minutes. */
function troubles() {
  const { seen, step, start, end } = frameOf(CHARTS.ops), long = Math.max(MINUTE, 3 * step * 1000), some = new Map(), o = [], disk = D.disk && 100 * D.disk.fsUsedSize / D.disk.fsTotalSize;
  for (const p of seen) { const k = Math.floor(p.t / long); if (!some.has(k)) some.set(k, []); some.get(k).push(p) }
  const all = [...some].filter(([, s]) => s.length > 2).map(([k, s]) => { const m = f => meanOf(f, s), n = m(v => reads(v) + writes(v) + v[5]), failed = m(v => v[17]), docs = m(v => v[14]), looked = m(v => v[15]); return { t: k * long, cpu: m(processor), failed: failed > .2 && n ? 100 * failed / n : 0, seen: looked > 1000 ? looked / Math.max(docs, 1) : 0, conns: m(v => v[CONNS]) } });
  /** The worst of these minutes, if it was over a limit. */
  const worst = (what, limit) => { const w = all.reduce((a, b) => !a || b[what] > a[what] ? b : a, null); return w && w[what] > limit ? w : null };
  const add = (k, w, name, text) => o.push([k, name, `${text} ${!S.zoom && end - start > 8 * long ? btn("showtime", "Show this time", "link", `${w.t - 3 * long}:${w.t + 4 * long}`) : ""}`]), at = w => `around ${chartTime(w.t, "")}`, when = w => `from=${w.t - long}&to=${w.t + 2 * long}`;
  let w;
  if (w = worst("failed", 5)) add("failed", w, "Many", `<b>${num(w.failed)}% of commands failed ${at(w)}.</b> The <a href="#logs/?kind=failed&${when(w)}">Logs</a> say which.`);
  if (w = worst("cpu", 85)) add("cpu", w, "High", `<b>The processor was ${num(w.cpu)}% busy ${at(w)}.</b> <a href="#slow-queries/?${when(w)}">Slow queries</a> shows what took long.`);
  if (w = worst("seen", 100)) add("seen", w, "High", `<b>Queries scanned ${num(w.seen)} documents for each result ${at(w)}.</b> An index is probably missing: see <a href="#slow-queries/?${when(w)}">Slow queries</a>.`);
  if (w = D.now && worst("conns", .8 * Number(D.now.most))) add("conns", w, "Near limit", `<b>${num(w.conns)} of ${num(D.now.most)} connections were open ${at(w)}.</b> New ones are refused at the limit.`);
  if (disk > 90) o.push(["disk", "Nearly full", `<b>The disk is ${num(disk)}% full.</b> ${size(D.disk.fsTotalSize - D.disk.fsUsedSize)} are left.`]);
  return o;
}
const troubleList = all => all.map(t => alert(t[2], "warn")).join("");

// ---- the vital numbers ----
function vital(k, ills) {
  const { f } = VITALS[k], c = CHARTS[k], { seen, live, start, end } = frameOf(CHARTS.ops), s = sumUp(f, seen), v = live ? s.now : s.mean, old = meanOf(f, beforeOf(start, end)), up = old > 0 && s.mean !== null ? 100 * (s.mean / old - 1) : null, bad = ills.find(t => t[0] === k);
  // more failures and longer waits are bad news; more of the rest is only more
  const worse = (k === "failed" && s.mean > .5 || k === "time") && up > 50, words = up === null ? "" : Math.abs(up) < 1 ? "Steady" : `${up > 999 ? "10×+" : num(Math.abs(up)) + "%"}<span class="hidden"> ${up > 0 ? "more" : "less"} than ${beforeName()}</span>`;
  const arrow = !words || Math.abs(up) < 1 ? "" : `<svg class="i arrow" viewBox="0 0 16 16" aria-hidden="true"><path d="${up > 0 ? "M4.5 11.5l7-7M6 4.5h5.5V10" : "M4.5 4.5l7 7M11.5 6v5.5H6"}"/></svg>`;
  const change = !words ? "" : worse && !bad ? state("warn", arrow + words) : `<span class="change">${arrow}${words}</span>`;
  return `<span class="name">${VITALS[k].name}</span><b>${v === null ? "–" : c.fmt(v)}${k === "conns" && D.now ? ` <small>of ${num(D.now.most)}</small>` : ""}</b><span class="about">${bad ? state("warn", bad[1]) : change || `<span>${s.high ? `Peak ${c.fmt(s.high.y)}` : "None yet"}</span>`}</span>${trend(f, seen)}`;
}
/** A small line without axes. */
function trend(f, seen) {
  const all = thin([f], seen, 48).all.map(p => p.y[0]), n = all.length - 1, most = Math.max(...all, 1e-9), parts = n < 2 ? [] : pieces(all, (y, i) => `${(100 * i / n).toFixed(1)} ${(30 - 26 * y / most).toFixed(1)}`);
  return `<svg class="trend" viewBox="0 0 100 32" preserveAspectRatio="none" aria-hidden="true"><path d="${parts.map(p => areaOf(p, 32)).join("")}"/><path d="${parts.map(p => "M" + p.join("L")).join("")}"/></svg>`;
}
/** The places of a line, in pieces: where there is no value there is a gap. */
const pieces = (all, at) => { const o = []; let open = false; all.forEach((y, i) => { if (y === null) return void (open = false); if (!open) o.push([]); open = true; o.at(-1).push(at(y, i)) }); return o };
const areaOf = (p, low) => `M${p[0].split(" ")[0]} ${low}L${p.join("L")}V${low}Z`;

// ---- the strip with all that is kept, to choose a time from ----
function strip(svg) {
  const all = keptOf();
  svg.closest(".m-day").hidden = all.length < 3;
  const W = svg.clientWidth, H = svg.clientHeight, B = H - 20;
  if (!W) return;
  const first = all[0].t, last = all.at(-1).t, { f } = VITALS[S.vital], { all: some } = thin([f], all, W / 3), most = Math.max(...some.map(p => p.y[0] ?? 0), 1e-9), x = t => W * (t - first) / (last - first), { start, end } = frameOf(CHARTS.ops), a = Math.max(0, x(start)), b = Math.max(a + 3, Math.min(W, x(end)));
  // where the server did not run for a while, the line has a gap
  const apart = some.map((p, i) => p.t - (some[i - 1]?.t ?? p.t)), usual = [...apart].sort((a, b) => a - b)[apart.length >> 1];
  const area = pieces(some.map((p, i) => apart[i] > 6 * usual ? null : p.y[0]), (v, i) => `${x(some[i].t).toFixed(1)} ${(B - (B - 6) * v / most).toFixed(1)}`).map(p => areaOf(p, B)).join(""), times = moments(first, last, W / 90), out = b - a < 28 ? 5 : 0; // the handles of a short time are beside it, so that it can be moved
  svg.innerHTML = `<clipPath id="chosen"><rect x="${a}" width="${b - a}" height="${B}"/></clipPath><path d="${area}" fill="var(--muted)" fill-opacity=".22"/><path d="${area}" fill="var(--c0)" fill-opacity=".45" clip-path="url(#chosen)"/><path d="M0 ${B + .5}H${W}" stroke="var(--edge)"/>`
    + times.all.map(t => { const px = x(t); return px < 20 || px > W - 20 ? "" : `<text x="${px.toFixed(1)}" y="${H - 3}" text-anchor="middle">${axisTime(t, times)}</text>` }).join("")
    + `<rect class="chosen" x="${a}" y=".5" width="${b - a}" height="${B}" rx="3" fill="var(--c0)" fill-opacity=".08" stroke="var(--c0)"/>` + [a - out, b + out].map(p => `<rect class="grip" x="${Math.max(0, Math.min(W - 7, p - 3.5))}" y="${B / 2 - 9}" width="7" height="18" rx="3.5" fill="var(--card)" stroke="var(--c0)"/>`).join("");
  put("kept", last - first > 25 * 36e5 ? `Last ${num(Math.ceil((last - first) / 864e5))} days` : last - first > 23.5 * 36e5 ? "Last 24 hours" : `Since ${chartTime(first, "")}`);
  svg.plot = { first, last, x, a, b, out, W, start, end, time: px => first + (last - first) * px / W };
}
/** Moves and changes the chosen time with the keyboard. */
function stripKey(e) {
  const p = e.target.plot, long = p && p.end - p.start, by = { ArrowLeft: [-.25, -.25], ArrowRight: [.25, .25], ArrowUp: [.25, -.25], ArrowDown: [-.5, .5], "+": [.25, -.25], "-": [-.5, .5] }[e.key];
  if (!p || !by) return;
  e.preventDefault();
  zoomTo(p.start + by[0] * long, p.end + by[1] * long, false);
  sayWindow(); tell(`Shown: ${$("#window").textContent}`);
}
/** The controls say what is shown while it changes, without being drawn anew. */
const sayWindow = () => { put("window", windowText()); put("against", against()); const z = $("#unzoom"); if (z) z.hidden = !S.zoom; $$("[data-act=span]").forEach(b => b.setAttribute("aria-pressed", !S.zoom && b.dataset.arg === S.range)); const h = $("[data-act=hold]"); if (h) h.hidden = S.range !== "live" || !!S.zoom; const c = $(".compare"); if (c) { $("input", c).disabled = !comparable(); $("span span", c).textContent = ` with ${beforeName()}` } };

// ---- dragging: over a chart it chooses a time, on the strip it moves, widens or chooses one ----
let drag = null;
addEventListener("pointerdown", e => {
  const s = e.target.closest?.("#strip svg"), box = e.target.closest?.("[data-pick]") ? null : e.target.closest?.(".metrics .draw, dialog .draw")?.closest(".chart");
  if (e.button || !(s?.plot || box?.plot?.mean?.length && e.pointerType !== "touch")) return;
  const svg = s || $(".draw svg", box), left = svg.getBoundingClientRect().left, px = e.clientX - left;
  if (s) { const { a, b, out, start, end } = s.plot, wide = e.pointerType === "touch" ? 22 : 10, what = px > a - wide && px < a + (out ? 0 : wide) ? "start" : px < b + wide && px > b - (out ? 0 : wide) ? "end" : px >= a && px <= b && b - a < s.plot.W - 2 ? "move" : "new"; drag = { s, left, px, what, start, end, plot: s.plot } }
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
  else { writeTime(); seekNear() }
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
  const { mean, x, c, on, range } = box.plot, i = box.over == null ? by < 0 ? mean.length : mean.length - 2 : mean.reduce((a, p, j) => Math.abs(x(p.t) - box.over) < Math.abs(x(mean[a].t) - box.over) ? j : a, 0);
  const p = mean[Math.max(0, Math.min(mean.length - 1, i + by))];
  hover(box, x(p.t));
  tell(`${clock(p.t, range)}: ${on.map(n => `${c.names[n]} ${p.y[n] === null ? "none" : c.fmt(p.y[n])}`).join(", ")}`);
});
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
  return `<div class="amount"><b>${size(all - used)}</b><span class="help">free of ${size(all)}</span></div><div class="m-parts" aria-hidden="true"><span class="c0" data-width="${own ? Math.max(.6, share(own)) : 0}"></span><span class="m-other" data-width="${share(used - own)}"></span></div><div class="stats"><table><tbody>${part("c0", "Databases", own)}${part("m-other", "Everything else", used - own)}${part("m-free", "Free", all - used)}</tbody></table></div>`;
}
function sizeBars() {
  const all = (D.sizes || []).filter(d => Number(d.sizeOnDisk)).sort((a, b) => Number(b.sizeOnDisk) - Number(a.sizeOnDisk)), most = Math.max(1, ...all.map(d => Number(d.sizeOnDisk)));
  return all.length ? `<div class="bars">${all.slice(0, 6).map(d => `<div><span class="cut" title="${esc(d.name)}">${esc(d.name)}</span><span>${bar(100 * Number(d.sizeOnDisk) / most)}</span><span class="n">${size(d.sizeOnDisk)}</span></div>`).join("")}</div>${all.length > 6 ? `<p class="help">And ${num(all.length - 6)} smaller ones.</p>` : ""}` : '<p class="help">There is nothing to show yet.</p>';
}

// ---- the page ----
SIGNS.enlarge = '<path d="M14.5 4H20v5.5M20 4l-6.5 6.5M9.5 20H4v-5.5M4 20l6.5-6.5"/>';
const grow = k => signBtn("grow", "enlarge", "Enlarge", k, "ghost small");
const chartCard = k => `<section class="plot"><div class="head"><h3 data-tip="${esc(helpOf(CHARTS[k]))}">${CHARTS[k].title}</h3>${grow(k)}</div>${drawing(k, undefined, true)}</section>`;
const STRIP = '<div class="m-day"><div class="m-over"><span id="kept"></span><span class="m-mouse">Drag here or on a chart to choose a time</span><span class="m-touch">Drag here to choose a time</span></div><div id="strip"><svg role="application" tabindex="0" aria-label="The time that is shown. The arrow keys left and right move it, up and down change its length."></svg></div></div>';
/** What the time that is shown can be compared to, in words. */
const beforeName = () => S.zoom ? "the time before" : { live: "the 2 minutes before", hour15: "the 15 minutes before", hour: "the hour before", day6: "the 6 hours before", day: "the day before", week: "the week before", month: "the 30 days before" }[S.range];
const against = () => comparable() ? `Arrows: change from ${beforeName()}` : "";
const comparable = () => { const { start, end } = frameOf(CHARTS.ops); return beforeOf(start, end).length > 2 };
function metricsPage() {
  const k = S.vital, live = S.range === "live" && !S.zoom, c = CHARTS[k], ills = troubles();
  return head("Metrics", "Activity and use of resources, over up to 30 days.", btn("savemetrics", sign("download") + "Download CSV"))
    + `<div class="metrics">${TOLD}<div class="m-band controls"><div class="seg" role="group" aria-label="Time range">${Object.entries(RANGES).map(([r, all]) => `<button type="button" aria-label="${all[0]}" data-act="span" data-arg="${r}" aria-pressed="${!S.zoom && S.range === r}">${r === "live" ? '<i class="dot"></i>' : ""}${rangeName(all)}</button>`).join("")}</div>
<button type="button" data-act="hold" ${live ? "" : "hidden"}>${S.paused ? "Resume" : "Pause"}</button><button type="button" id="unzoom" data-act="unzoom" ${S.zoom ? "" : "hidden"}>${sign("close")}Back to ${RANGES[S.range][0].toLowerCase()}</button>
<span id="window" class="m-window">${windowText()}</span><label class="switch compare" ${comparable() ? "" : 'title="The server has not kept what was before this"'}><span>Compare<span> with ${beforeName()}</span></span><input type="checkbox" role="switch" data-change="compare" ${S.compare ? "checked" : ""} ${comparable() ? "" : "disabled"}></label></div>
<div id="troubles">${troubleList(ills)}</div>
<section class="lead"><div class="vitals" role="group" aria-label="What the large chart shows">${Object.keys(VITALS).map(v => `<button type="button" data-act="vital" data-arg="${v}" aria-pressed="${v === k}" id="v-${v}">${vital(v, ills)}</button>`).join("")}</div>
<div class="stage"><div class="m-over"><div><h2>${c.title}</h2><p class="help">${helpOf(c)}</p></div><p class="help against" id="against">${against()}</p>${grow(k)}</div>${drawing(k, undefined, true, STRIP + '<div class="stats"></div>')}</div></section><div id="m-near">${nearHtml()}</div>
${Object.entries(METRICS).map(([t, all]) => [t, all.filter(x => x !== k)]).map(([t, all]) => `<h2 class="group">${t}</h2><div class="m-grid of${all.length}">${all.map(chartCard).join("")}</div>`).join("")}
<h2 class="group">Storage</h2><div class="m-grid of2"><section><div class="head"><h3>Disk</h3></div>${diskFacts()}</section><section><div class="head"><h3>Size of the databases</h3><a class="more" href="#databases">Databases</a></div>${sizeBars()}</section></div></div>`;
}
/** Brings what changes up to date. */
function showMetrics() {
  if (S.paused && S.range === "live" && !S.zoom) return void seekNear();
  const ills = troubles();
  for (const k in VITALS) put("v-" + k, vital(k, ills));
  put("troubles", troubleList(ills)); put("window", windowText()); put("against", against());
  $$(".chart").forEach(chart);
  drawStrip();
  if (!drag) { writeTime(); seekNear() }
}
const METRICS_PAGE = {
  load: async () => { S.vital ??= "ops"; S.solo ??= {}; addEventListener("resize", drawStrip); const past = Promise.all([pollPast(), pollKept()]); await Promise.all([past, pollNow(past), loadSizes()]); readTime(); setTimeout(() => { drawStrip(); seekNear() }) },
  html: metricsPage,
  tick: n => [...S.paused && S.range === "live" ? [] : [pollNow()], ...n % 5 ? [] : [pollKept(n % 60 ? ["hour"] : undefined)]],
  show: showMetrics,
};
/** What the charts show, as a file for a spreadsheet. */
function saveMetrics() {
  const all = Object.entries(CHARTS).filter(([, c]) => !c.data && !c.dots).flatMap(([k, c]) => c.lines.map((f, i) => [`${c.title}: ${c.names[i]}${k === "time" ? " (ms)" : c.bytes ? " (bytes)" : c.most ? " (%)" : ""}`, f]));
  const { start, live, seen } = frameOf(CHARTS.ops), rows = (live ? D.live.filter(p => p.t >= start) : seen).map(p => [new Date(p.t).toISOString(), ...all.map(([, f]) => { const v = f(p.v); return v === null ? "" : +v.toFixed(3) })]);
  saveAs(new Blob([[["Time", ...all.map(a => `"${a[0]}"`)], ...rows].map(r => r.join(",")).join("\n") + "\n"], { type: "text/csv" }), `kalkidb-metrics-${new Date().toISOString().slice(0, 16).replace(":", "-")}.csv`);
}
const saveAs = (blob, name) => { const a = document.createElement("a"); a.href = URL.createObjectURL(blob); a.download = name; a.click(); setTimeout(() => URL.revokeObjectURL(a.href), 60000) };
/** One chart over the whole window, with its numbers as a table too. */
function growChart(k) {
  const c = CHARTS[k], { all } = thin(c.lines, frameOf(c).seen, 120), exact = frameOf(c).seconds;
  dlg.className = "large";
  dlg.innerHTML = `${TOLD}<div class="m-over"><div><h2>${c.title}</h2><p class="help">${helpOf(c)} <span class="m-window">${windowText()}</span></p></div>${signBtn("cancel", "close", "Close", "", "ghost")}</div>${drawing(k, undefined, true, '<div class="stats"></div>')}<details><summary>All values</summary>${table(["Time", ...c.names.map(n => ">" + n)], [...all].reverse().map(p => `<tr><td>${chartTime(p.t, exact ? "live" : "")}</td>${p.y.map(y => `<td class="n">${y === null ? "–" : c.fmt(y)}</td>`).join("")}</tr>`))}</details>`;
  dlg.showModal(); finish(dlg);
}
V.metrics = METRICS_PAGE;
Object.assign(ACT, {
  savemetrics: saveMetrics,
  span: a => { S.range = a; S.zoom = null; S.paused = false; redraw(`[data-act=span][data-arg=${a}]`); showMetrics() },
  hold: () => { S.paused = !S.paused; redraw("[data-act=hold]") },
  showtime: a => { zoomTo(...a.split(":").map(Number), false); sayWindow(); $("#strip svg")?.focus({ preventScroll: true }) },
  unzoom: () => { S.zoom = null; redraw(`[data-act=span][data-arg=${S.range}]`); showMetrics() },
  compare: () => { S.compare = !S.compare; redraw("[data-change=compare]"); showMetrics() },
  vital: a => { S.vital = a; redraw("#v-" + a); showMetrics() },
  solo: a => { const [k, i] = a.split(":"); S.solo[k] = S.solo[k] === +i ? null : +i; $$(`.chart[data-chart=${k}]`).forEach(chart); $(`${dlg.open ? "dialog " : ""}[data-act=solo][data-arg="${a}"]`)?.focus({ preventScroll: true }) },
  grow: growChart,
  sametime: to => { location.hash = to },
});
