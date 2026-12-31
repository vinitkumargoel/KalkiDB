"use strict";
// Charts: what each one draws, how, and what a pointer over it shows. The server's counters come as points, see src/commands/recent.rs.

// a point: insert, query, update, delete, getmore, command, aggregate; microseconds and number of reads, then of writes; bytes in and out;
// processor time; documents returned, looked at, and written; commands that failed, all of these per second; connections; kilobytes of own memory
const POINT = 20, SUMS = 18, CONNS = 18, MEMORY = 19;
const points = raw => { const v = new DataView(raw.bytes.buffer, 5), o = []; for (let i = 0; i + 4 * POINT < raw.bytes.length; i += 4 * POINT) o.push(Array.from({ length: POINT }, (_, k) => v.getFloat32(i + 4 * k, true))); return o };
const reads = v => v[1] + v[4] + v[6], writes = v => v[0] + v[2] + v[3];
const each = (time, n) => n > 0.01 ? time / n / 1000 : null;
/** One amount for each of another. Its mean over a time is that of the sums, so that a quiet second counts less than a busy one. */
const ratio = (over, under, unit = 1) => Object.assign(v => under(v) > 0.01 ? over(v) / under(v) / unit : null, { over, under, unit });
const processor = v => v[13] / 1e4 / (D.now?.cores || 1);
const persec = v => per(v) + "/s", bytesec = v => size(v) + "/s", percent = v => num(v, v < 10 ? 1 : 0) + "%", millis = v => num(v, v < 10 ? 2 : 0) + " ms";
/** Of each chart its title, the lines with their names, how a value reads, and the least that its height stands for. `colors`: a measure
 *  has the same one everywhere (reads 0, writes 1). `unit`: what the numbers beside the chart count, as base and names. `most`: it never
 *  needs to be higher. `data`: points of its own, only live ones. `stack`: the lines are parts of a whole. `help`: what it means.
 *  `plain`: lines that run close to each other, without a wash. `limit`: what it can't go over, drawn once it gets near. */
const CHARTS = {
  ops: { title: "Operations per second", lines: [reads, writes], names: ["Reads", "Writes"], fmt: persec, least: 3, help: "Queries, pipelines and next batches are reads. Inserts, updates and deletes are writes." },
  time: { title: "Average response time", lines: [ratio(v => v[7], v => v[8], 1000), ratio(v => v[9], v => v[10], 1000)], names: ["Reads", "Writes"], fmt: millis, least: 0.03, unit: " ms", help: "How long the server took to answer, without the network." },
  kinds: { title: "Operations by kind", lines: [v => v[1], v => v[0], v => v[2], v => v[3], v => v[6] + v[4]], names: ["Queries", "Inserts", "Updates", "Deletes", "Other reads"], colors: [0, 2, 3, 1, 4], fmt: persec, least: 3, stack: true, help: "Together they are all operations. Other reads are pipelines and next batches. Select a name to see it alone." },
  commands: { title: "Other commands", lines: [v => v[5], v => v[4]], names: ["Commands", "Next batches"], colors: [0, 3], fmt: persec, least: 3, plain: true, help: "Commands that are no reads or writes, and requests for more of a long result." },
  failed: { title: "Failed commands", lines: [v => v[17]], names: ["Failed"], colors: ["e"], fmt: persec, least: 3, help: "Commands of programs that ended in an error." },
  docs: { title: "Documents", lines: [v => v[14], v => v[16]], names: ["Returned", "Written"], fmt: persec, least: 3, help: "How many went to programs, and how many were changed." },
  seen: { title: "Documents scanned per result", lines: [ratio(v => v[15], v => v[14])], names: ["Scanned"], fmt: v => num(v, v < 10 ? 1 : 0), least: 3, help: "Close to 1 is best. A high number means that an index is missing." },
  net: { title: "Network", lines: [v => v[12], v => v[11]], names: ["Out", "In"], colors: [0, 2], fmt: bytesec, least: 3000, bytes: true, unit: "/s", help: "What went to programs, and what came from them." },
  cpu: { title: "Processor", lines: [processor], names: ["Of all cores"], fmt: percent, least: 3, most: 100, help: "What the database takes of all cores together." },
  memory: { title: "Memory", lines: [v => v[MEMORY] * 1024], names: ["Own memory"], fmt: v => size(v), least: 3e6, bytes: true, help: "What the database holds itself, without the system's cache of its files." },
  conns: { title: "Connections", lines: [v => v[CONNS]], names: ["Open"], fmt: v => num(v), least: 3, limit: () => Number(D.now?.most) || 0, help: () => D.now ? `${num(D.now.most)} are allowed at a time. ${Number(D.now.refused) ? num(D.now.refused) : "None"} refused since the server started.` : "" },
  open: { title: "Open connections", lines: [v => v[CONNS]], names: ["Open"], fmt: v => num(v), least: 3, data: () => D.live },
  slow: { title: "When they ran, and how long they took", names: ["Reads", "Writes"], dots: () => D.each || [] },
  ...CHARTS_OF_FILES,
};
/** The points of the past, each with its moment: the server says how many seconds old it is, as it did not run all the time. */
const pastOf = r => { const ago = new DataView(r.ago.bytes.buffer, 5), now = Date.now(); return points(r.v).map((v, i) => ({ t: now - ago.getFloat32(4 * i, true) * 1000, v })) };
/** Which of what the server keeps to ask for. */
const tierOf = range => /^day/.test(range) ? { day: true } : FAR.test(range) ? { month: true } : {};
const FAR = /^(week|month)$/;
/** The server keeps an hour in steps of 5 seconds, a day in steps of a minute and a month in steps of 15 minutes. Name, seconds, seconds of a step, and the name on a phone. */
const RANGES = { live: ["Live", 120, 1], hour15: ["15 min", 900, 5, "15m"], hour: ["1 hour", 3600, 5, "1h"], day6: ["6 hours", 21600, 60, "6h"], day: ["24 hours", 86400, 60, "24h"], week: ["7 days", 604800, 900, "7d"], month: ["30 days", 2592000, 900, "30d"] };
const clock = (t, range) => new Date(t).toLocaleTimeString("en", { hour: "2-digit", minute: "2-digit", ...range === "live" ? { second: "2-digit" } : {}, hourCycle: "h23" });
/** A moment of a chart, with its day when it is more than one ago. */
const chartTime = (t, range) => `${Date.now() - t > 86400000 ? `${new Date(t).toLocaleDateString("en-GB", { day: "numeric", month: "short" })}, ` : ""}${clock(t, range)}`;
/** A moment on the axis of time. */
const axisTime = (t, times) => times.days ? new Date(t).toLocaleDateString("en-GB", { day: "numeric", month: "short" }) : clock(t, times.fine ? "live" : "");
const helpOf = c => typeof c.help === "function" ? c.help() : c.help || "";
const colorOf = (c, i) => c.colors?.[i] ?? i;
const seriesOf = (c, range) => c.data ? c.data() : range === "live" ? D.live : D.past[range] || [];
/** The time that a chart shows, and its points. On the page Metrics a part of the past can be chosen, S.zoom. */
function frameOf(c) {
  // a live point is the mean of the 5 seconds before it, as those of the past are: one for each 5 seconds, and the newest, say it all
  const range = c.data ? "live" : S.range, zoom = !c.data && where() === "metrics" && S.zoom;
  if (zoom) {
    // the finest that reaches back far enough
    const [from, to] = zoom, kept = [[D.past.hour, 5], [D.past.day, 60], [D.past.month, 900]].filter(([a]) => a?.length), [all, step] = kept.find(([a]) => a[0].t <= from + 5000) || kept.at(-1) || [[], 60];
    return { start: from, end: to, step, seconds: to - from < 600000, seen: all.filter(p => p.t >= from && p.t <= to), zoom: true };
  }
  const d = seriesOf(c, range), [, secs, step] = RANGES[range], end = d.at(-1)?.t || Date.now(), start = end - secs * 1000, slot = p => Math.floor(p.t / 5000);
  return { start, end, step, seconds: range === "live", seen: d.filter((p, i) => p.t >= start && (d !== D.live || i === d.length - 1 || slot(d[i + 1]) !== slot(p))), live: range === "live" };
}
/** The mean of a line over some points: null if there is none. */
function meanOf(f, some) {
  if (f.under) { const n = some.reduce((a, p) => a + f.under(p.v), 0); return n / (some.length || 1) > 0.01 ? some.reduce((a, p) => a + f.over(p.v), 0) / n / f.unit : null }
  const v = some.map(p => f(p.v)).filter(x => x !== null);
  return v.length ? v.reduce((a, b) => a + b) / v.length : null;
}
/** What a line comes to in a time: the last value, the mean, the lowest and the highest with their moments, of all points and not of what is drawn. */
function sumUp(f, some) {
  let low = null, high = null;
  for (const p of some) { const y = f(p.v); if (y === null) continue; if (!low || y < low.y) low = { y, t: p.t }; if (!high || y > high.y) high = { y, t: p.t } }
  return { now: some.length ? f(some.at(-1).v) : null, mean: meanOf(f, some), low, high };
}
/** Fewer points than there are pixels for them: each the mean of some, with the lowest and highest among them. */
function thin(lines, seen, most) {
  const bin = Math.max(1, Math.ceil(seen.length / most)), o = [];
  for (let i = 0; i < seen.length; i += bin) {
    const s = seen.slice(i, i + bin), one = bin === 1, vals = one ? null : lines.map(f => s.map(p => f(p.v)).filter(v => v !== null));
    o.push({ t: s.at(-1).t, y: lines.map(f => one ? f(s[0].v) : meanOf(f, s)), ...one ? {} : { low: vals.map(v => v.length ? Math.min(...v) : null), high: vals.map(v => v.length ? Math.max(...v) : null) } });
  }
  return { bin, all: o };
}
/** The steps of an axis: three or four, between round numbers, with as little as possible left empty above the highest value. */
function steps(top) {
  const all = [3, 4].flatMap(n => [1, 2, 2.5, 5, 10].map(m => ({ n, unit: +(m * 10 ** Math.floor(Math.log10(top / n))).toPrecision(3) }))).filter(s => s.unit * s.n >= top * .999), { n, unit } = all.reduce((a, b) => b.unit * b.n < a.unit * a.n * .999 ? b : a);
  return { n, unit, max: unit * n, digits: (String(+unit.toFixed(4)).split(".")[1] || "").length };
}
/** Round moments for the axis of time, as many as have room. */
function moments(start, end, room) {
  const long = end - start > 2 * 864e5, step = (long ? [86400, 172800, 432000, 864000] : [5, 10, 15, 30, 60, 120, 300, 600, 900, 1800, 3600, 7200, 10800, 14400, 21600, 43200]).find(s => (end - start) / 1000 / s <= Math.max(2, room)) * 1000 || 864e5, zone = new Date(end).getTimezoneOffset() * 60000, o = [];
  for (let t = Math.ceil((start - zone) / step) * step + zone; t <= end; t += step) o.push(t);
  return { all: o, fine: step < 60000, days: long };
}
/** The lines of a chart that are shown: all, or the one that was chosen in its legend. */
const shownOf = (c, k) => { const one = S.solo?.[k]; return c.lines.map((_, i) => i).filter(i => one == null || i === one) };
let washes = 0;
/** Draws the chart in a box, with the points of the range that is chosen. */
function chart(box) {
  const k = box.dataset.chart, c = CHARTS[k], svg = $(".draw svg", box), W = svg.clientWidth, H = svg.clientHeight;
  if (!W || box.drag) return;
  if (c.dots) return dots(box, c, svg, W, H);
  const { start, end, step, seconds, seen, live } = frameOf(c), on = shownOf(c, k), stack = c.stack && on.length > 1, big = H > 240, L = c.unit ? 72 : c.bytes ? 56 : 46, R = W - 6, T = big ? 22 : 8, B = H - 24;
  const { bin, all: mean } = thin(c.lines, seen, Math.min(240, W / 2.5)), before = !c.data && S.compare && where() === "metrics" ? thin(c.lines, beforeOf(start, end), 240).all.map(p => ({ ...p, t: p.t + end - start })) : [];
  // where a line is: at its value, or on top of those below it
  const at = (p, i) => p.y[i] === null ? null : stack ? on.slice(0, on.indexOf(i) + 1).reduce((a, j) => a + (p.y[j] || 0), 0) : p.y[i], last = on.at(-1), band = bin > 1 && on.length < 3 && !before.length, limit = c.limit?.() || 0, near = limit && Math.max(...mean.map(p => p.y[0])) > limit * .6, whole = p => stack ? [at(p, last)] : on.map(i => p.y[i]);
  const { n: lines, max: high, digits } = steps(Math.max(c.least, ...mean.flatMap(whole), ...before.flatMap(whole), near ? limit : 0, ...band ? mean.flatMap(p => on.map(i => p.high[i])) : [])), max = Math.min(high, c.most || high), x = t => L + (R - L) * (t - start) / (end - start), y = v => B - (B - T) * v / max;
  const label = v => c.bytes ? (v >= 1000 && v < 1e6 ? +(v / 1000).toFixed(1) + " KB" : size(v)).replace(/\.0 /, " ") + (c.unit || "") : c.unit ? +v.toFixed(4) + c.unit : c.most ? num(v, digits) + "%" : max >= 10000 ? v && v < 1e6 ? +(v / 1000).toFixed(1) + "K" : short(v) : num(v, digits);
  let o = Array.from({ length: lines + 1 }, (_, i) => max * i / lines).map((v, i) => `<path d="M${L} ${Math.round(y(v)) + .5}H${R}" stroke="var(--${i ? "grid" : "edge"})"/><text x="${L - 8}" y="${y(v) + 4}" text-anchor="end">${label(max === high ? v : Math.round(v))}</text>`).join("");
  const times = moments(start, end, (R - L) / (seconds ? 100 : 76));
  o += times.all.filter(t => x(t) > L + 16 && x(t) < R - 16).map(t => `<text x="${x(t).toFixed(1)}" y="${H - 5}" text-anchor="middle">${axisTime(t, times)}</text>`).join("");
  /** The parts of a line: what is missing stays a gap, but the past comes in steps of 5 seconds. */
  const parts = (all, of, most) => { const o = []; let was = null; for (const p of all) { const v = of(p); if (v === null) { was = null; continue } if (!was || p.t - was > most) o.push([]); o.at(-1).push([x(p.t).toFixed(1), y(Math.min(v, max)).toFixed(1), p]); was = p.t } return o };
  const gap = live ? 15000 : 4000 * step * bin, path = all => all.map(s => "M" + s.map(q => q[0] + " " + q[1]).join("L") + (s.length < 2 ? `L${s[0][0]} ${s[0][1]}` : "")).join(""), id = box.wash ??= ++washes;
  if (before.length) for (const i of stack ? [last] : on) o += `<path d="${path(parts(before, p => at(p, i), 1e9))}" fill="none" stroke="var(--${stack ? "muted" : "c" + colorOf(c, i)})" stroke-opacity=".75" stroke-width="1.5" stroke-dasharray="2 4" stroke-linecap="round"/>`;
  if (near) o += `<path d="M${L} ${y(limit)}H${R}" stroke="var(--muted)" stroke-width="1.5" stroke-dasharray="6 4"/><text x="${R}" y="${y(limit) + 16}" text-anchor="end">Limit ${num(limit)}</text>`;
  for (const i of stack ? [...on].reverse() : on) {
    const color = `var(--c${colorOf(c, i)})`, all = parts(mean, p => at(p, i), gap), under = on[on.indexOf(i) - 1];
    if (stack) o += all.map(s => `<path d="M${s.map(q => q[0] + " " + q[1]).join("L")}L${[...s].reverse().map(q => q[0] + " " + (under == null ? B : y(Math.min(at(q[2], under) ?? 0, max)).toFixed(1))).join("L")}Z" fill="${color}" fill-opacity=".3"/>`).join("");
    else if (on.length < (c.plain ? 2 : 3)) {
      o += `<linearGradient id="w${id}-${i}" gradientUnits="userSpaceOnUse" x1="0" x2="0" y1="${T}" y2="${B}"><stop stop-color="${color}" stop-opacity=".2"/><stop offset="1" stop-color="${color}" stop-opacity=".02"/></linearGradient>` + all.map(s => `<path d="M${s[0][0]} ${B}L${s.map(q => q[0] + " " + q[1]).join("L")}V${B}Z" fill="url(#w${id}-${i})"/>`).join("");
      if (band) o += all.map(s => `<path d="M${s.map(q => q[0] + " " + y(Math.min(q[2].high[i], max)).toFixed(1)).join("L")}L${[...s].reverse().map(q => q[0] + " " + y(Math.min(q[2].low[i], max)).toFixed(1)).join("L")}Z" fill="${color}" fill-opacity=".16"/>`).join("");
    }
    o += `<path d="${path(all)}" fill="none" stroke="${color}" stroke-width="${stack ? 1.5 : 2}" stroke-linejoin="round" stroke-linecap="round"/>`;
  }
  // what was before the server started, or before it kept anything
  if (seen.length && x(seen[0].t) > L + 170) o += `<text x="${((L + x(seen[0].t)) / 2).toFixed(1)}" y="${(T + B) / 2}" text-anchor="middle">Nothing before ${chartTime(seen[0].t, seconds ? "live" : "")}</text>`;
  const sums = c.lines.map(f => sumUp(f, seen));
  if (big && mean.length > 2 && !stack) { // the highest of all, with its number
    const i = on.reduce((a, b) => (sums[b].high?.y ?? -1) > (sums[a].high?.y ?? -1) ? b : a), h = sums[i].high;
    if (h?.y > 0) { const px = x(h.t), py = y(Math.min(h.y, max)); o += `<circle cx="${px.toFixed(1)}" cy="${py.toFixed(1)}" r="4" fill="var(--c${colorOf(c, i)})" stroke="var(--card)" stroke-width="2"/><text class="peak" x="${px.toFixed(1)}" y="${(py - 10).toFixed(1)}" text-anchor="${px < L + 50 ? "start" : px > R - 50 ? "end" : "middle"}">${c.fmt(h.y)}</text>` }
  }
  if (live && mean.length > 2 && !stack) o += on.map(i => { const p = mean.at(-1), v = at(p, i); return v === null ? "" : `<circle cx="${x(p.t)}" cy="${y(Math.min(v, max))}" r="4" fill="var(--c${colorOf(c, i)})" stroke="var(--card)" stroke-width="2"/>` }).join("");
  const none = mean.length < (live ? 2 : 3);
  if (none) o = `<text x="${W / 2}" y="${H / 2}" text-anchor="middle">${S.zoom ? "Nothing was kept of this time" : "Collecting data. The first line takes a few seconds."}</text>`;
  svg.innerHTML = o + '<path class="x" stroke="var(--muted)"/>' + c.lines.map((_, i) => `<circle class="at" r="4.5" fill="var(--c${colorOf(c, i)})" stroke="var(--card)" stroke-width="2" visibility="hidden"/>`).join("") + '<path class="sel" fill="var(--ink)" fill-opacity=".09"/>';
  box.plot = { mean: none ? [] : mean, x, y, L, R, T, B, c, k, on, at, stack, range: seconds || (end - start < 600000) ? "live" : "", max, start, end, sums, before };
  legend(box); stats(box);
  if (box.over != null) hover(box, box.over, box.told);
}
/** The names of the lines, each with a value: the last one, or that under the pointer. A name shows its line alone. */
function legend(box, p) {
  const e = $(".legend", box), { c, k, sums, on, before } = box.plot;
  if (!e) return;
  const old = before.length ? beforeName() : "", is = c.names.join() + on + old, pick = c.names.length > 1 && e.dataset.pick;
  if (e.is !== is) { // else a name that has the focus would lose it every second
    e.is = is;
    e.innerHTML = c.names.map((n, i) => { const t = `<i class="c${colorOf(c, i)}"></i>${n} <b></b>`; return pick ? `<button type="button" data-act="solo" data-arg="${k}:${i}" aria-pressed="${on.length === 1 && on[0] === i}" class="${on.includes(i) ? "" : "off"}">${t}</button>` : `<span>${t}</span>` }).join("") + (old ? `<span class="old"><svg viewBox="0 0 18 4" aria-hidden="true"><path d="M1 2H17" stroke="currentColor" stroke-width="2" stroke-dasharray="1 4" stroke-linecap="round"/></svg>${old[0].toUpperCase() + old.slice(1)}</span>` : "");
  }
  const fixed = e.dataset.pick && !frameOf(c).live;
  $$("b", e).forEach((b, i) => { const v = p ? p.y[i] : fixed ? sums[i].mean : sums[i].now, t = v == null ? "–" : c.fmt(v); if (b.textContent !== t) b.textContent = t });
}
/** What every line comes to in the time that is shown, as a table, where a chart has one. */
function stats(box) {
  const e = $(".stats", box), { c, sums, on, before, range } = box.plot;
  if (!e) return;
  const v = x => x == null ? "–" : c.fmt(x), when = h => h ? `${v(h.y)} <span class="help">at ${chartTime(h.t, range)}</span>` : "–", html = `<table><thead><tr><th>${before.length ? "Line" : '<span class="hidden">Line</span>'}</th><th class="n">Last</th><th class="n">Average</th>${before.length ? '<th class="n">Average before</th>' : ""}<th class="n">Lowest</th><th class="n">Highest</th></tr></thead><tbody>${c.names.map((n, i) => `<tr class="${on.includes(i) ? "" : "off"}"><td><i class="c${colorOf(c, i)}"></i>${n}</td><td class="n" data-name="Last">${v(sums[i].now)}</td><td class="n" data-name="Average"><b>${v(sums[i].mean)}</b></td>${before.length ? `<td class="n" data-name="Average before">${v(meanOf(c.lines[i], beforeOf(box.plot.start, box.plot.end)))}</td>` : ""}<td class="n" data-name="Lowest">${when(sums[i].low)}</td><td class="n" data-name="Highest">${when(sums[i].high)}</td></tr>`).join("")}</tbody></table>`;
  if (e.last !== html) e.innerHTML = e.last = html;
}
/** Shows the values at a place of a chart, `px` from its left. The other charts of the same time show the same moment, in their legends: `told` is false for them. */
function hover(box, px, told = true) {
  const { mean, x, y, L, R, T, B, c, range, max, spots, on, at, stack, before, start, end } = box.plot, tip = $(".tip", box), off = px == null || !(mean || spots).length || px < L - 10 || px > R + 10, line = $(".x", box);
  const was = box.over != null;
  box.over = off ? null : px; box.told = told; tip.hidden = off || !told;
  if (off) { line?.setAttribute("d", ""); $$(".at", box).forEach(e => e.setAttribute("visibility", "hidden")); if (was && !spots) legend(box); return }
  if (spots) return hoverDots(box, px);
  const near = all => all.reduce((a, b) => Math.abs(x(b.t) - px) < Math.abs(x(a.t) - px) ? b : a), p = near(mean), cx = x(p.t), old = before.length ? near(before) : null, v = n => n == null ? "none" : c.fmt(n);
  line.setAttribute("d", `M${cx} ${T}V${B}`);
  $$(".at", box).forEach((e, i) => { const n = on.includes(i) ? at(p, i) : null; e.setAttribute("visibility", n === null ? "hidden" : "visible"); e.setAttribute("cx", cx); e.setAttribute("cy", y(Math.min(n ?? 0, max))) });
  legend(box, p);
  if (!told) return;
  tip.innerHTML = `${old ? `<div class="then"><span></span><span>${chartTime(p.t, range)}</span><span>${chartTime(old.t - end + start, range)}</span></div>` : `<b>${chartTime(p.t, range)}</b>`}${on.map(i => `<div><span><i class="c${colorOf(c, i)}"></i>${c.names[i]}</span><span>${v(p.y[i])}</span>${old ? `<span>${v(old.y[i])}</span>` : ""}</div>`).join("")}${stack ? `<div class="sum"><span>Together</span><span>${v(at(p, on.at(-1)))}</span>${old ? `<span>${v(at(old, on.at(-1)))}</span>` : ""}</div>` : ""}`;
  tip.style.left = Math.max(0, cx + 14 + tip.offsetWidth > box.clientWidth ? cx - 14 - tip.offsetWidth : cx + 14) + "px";
}
/** Single operations: when each one was, and how long it took. */
function dots(box, c, svg, W, H) {
  const all = c.dots(), L = 56, R = W - 8, T = 8, B = H - 22, end = Math.max(Date.now(), ...all.map(p => p.t)), start = Math.min(end - 60000, ...all.map(p => p.t)), { n: lines, unit, max } = steps(Math.max(10, ...all.map(p => p.y)));
  const x = t => L + (R - L) * (t - start) / (end - start), y = v => B - (B - T) * v / max, when = t => end - start > 86400000 ? new Date(t).toLocaleString("en-GB", { day: "numeric", month: "short", hour: "2-digit", minute: "2-digit" }) : clock(t, end - start < 600000 ? "live" : "");
  svg.innerHTML = Array.from({ length: lines + 1 }, (_, i) => i).map(i => `<path d="M${L} ${y(unit * i)}H${R}" stroke="var(--grid)"/><text x="${L - 8}" y="${y(unit * i) + 4}" text-anchor="end">${took(unit * i * 1000)}</text>`).join("")
    + [0, .5, 1].map((f, k) => `<text x="${L + (R - L) * f}" y="${H - 4}" text-anchor="${["start", "middle", "end"][k]}">${when(start + (end - start) * f)}</text>`).join("")
    + all.map(p => `<circle cx="${x(p.t).toFixed(1)}" cy="${y(p.y).toFixed(1)}" r="4" fill="var(--c${p.kind})" fill-opacity=".75" stroke="var(--card)"/>`).join("") + '<circle class="at" r="6" fill="none" stroke="var(--ink)" stroke-width="2" visibility="hidden"/>';
  $(".legend", box).innerHTML = c.names.map((n, i) => `<span><i class="c${i}"></i>${n}</span>`).join("");
  box.plot = { spots: all.map(p => ({ ...p, px: x(p.t), py: y(p.y) })), L, R, c, when };
}
function hoverDots(box, px) {
  const { spots, when } = box.plot, tip = $(".tip", box), py = box.overY ?? 0, far = p => (p.px - px) ** 2 + (p.py - py) ** 2, p = spots.reduce((a, b) => far(b) < far(a) ? b : a), ring = $(".at", box);
  tip.hidden = far(p) > 1600; ring.setAttribute("visibility", tip.hidden ? "hidden" : "visible");
  if (tip.hidden) return;
  ring.setAttribute("cx", p.px); ring.setAttribute("cy", p.py);
  tip.innerHTML = `<b>${esc(p.what)}</b><div><span>Took</span><span>${took(p.y * 1000)}</span></div><div><span>At</span><span>${when(p.t)}</span></div>`;
  tip.style.left = Math.max(0, p.px + 12 + tip.offsetWidth > box.clientWidth ? p.px - 12 - tip.offsetWidth : p.px + 12) + "px";
}
/** The card of a chart. */
const plot = (k, title = CHARTS[k].title) => `<section class="plot"><h2>${title}</h2>${drawing(k, title)}</section>`;
/** Its inside. `pick`: the names in the legend can be chosen. `more`: what comes after it, such as a place for its table. */
const drawing = (k, title = CHARTS[k].title, pick = "", more = "") => `<div class="chart" data-chart="${k}"><div class="legend" ${pick && 'data-pick="1"'}></div><div class="draw"><svg role="img" ${pick && 'tabindex="0"'} aria-label="${title}: ${CHARTS[k].names.join(", ").toLowerCase()}${pick && ". The arrow keys left and right read out its values"}"></svg><div class="tip" hidden></div></div>${more}</div>`;
/** A small line without axes, for a tile. */
function spark(f, color = 0) {
  const v = D.live.slice(-60).map(p => f(p.v) ?? 0), most = Math.max(...v, 1e-9), n = v.length - 1, at = (y, i) => `${(100 * i / n).toFixed(1)} ${(27 - 24 * y / most).toFixed(1)}`;
  return n < 2 ? '<svg class="spark" aria-hidden="true"></svg>' : `<svg class="spark" viewBox="0 0 100 28" preserveAspectRatio="none" aria-hidden="true"><path d="M0 28L${v.map(at).join("L")}L100 28Z" fill="var(--c${color})" fill-opacity=".1"/><path d="M${v.map(at).join("L")}" fill="none" stroke="var(--c${color})" stroke-width="1.5" vector-effect="non-scaling-stroke" stroke-linejoin="round"/></svg>`;
}
/** The same moment in all charts that show the same time. */
function point(target, clientX, clientY) {
  const box = target.closest?.(".draw")?.closest(".chart"), at = box && clientX - $(".draw svg", box).getBoundingClientRect().left, whole = !!box && !CHARTS[box.dataset.chart].data && !CHARTS[box.dataset.chart].dots;
  if (box) box.overY = clientY - $(".draw svg", box).getBoundingClientRect().top;
  const share = whole && box.plot ? (at - box.plot.L) / (box.plot.R - box.plot.L) : null;
  for (const c of $$(".chart")) if (c.plot) {
    const also = whole && c !== box && c.plot.mean && !c.plot.c.data && box.contains(target);
    hover(c, c === box ? at : also && share >= 0 && share <= 1 ? c.plot.L + share * (c.plot.R - c.plot.L) : null, c === box);
  }
}
