"use strict";
// Charts: what each one draws, how, and what a pointer over it shows. The server's counters come as points, see src/commands/recent.rs.

// a point: insert, query, update, delete, getmore, command, aggregate; microseconds and number of reads, then of writes; bytes in and out;
// processor time; documents returned, looked at, and written; commands that failed, all of these per second; connections; kilobytes of own memory
const POINT = 20, SUMS = 18, CONNS = 18, MEMORY = 19;
const points = raw => { const v = new DataView(raw.bytes.buffer, 5), o = []; for (let i = 0; i + 4 * POINT < raw.bytes.length; i += 4 * POINT) o.push(Array.from({ length: POINT }, (_, k) => v.getFloat32(i + 4 * k, true))); return o };
const reads = v => v[1] + v[4] + v[6], writes = v => v[0] + v[2] + v[3];
const each = (time, n) => n > 0.01 ? time / n / 1000 : null;
const processor = v => v[13] / 1e4 / (D.now?.cores || 1);
const persec = v => per(v) + "/s", bytesec = v => size(v) + "/s", percent = v => num(v, v < 10 ? 1 : 0) + "%";
/** Of each chart its title, the lines with their names, how a value reads, and the least that its height stands for. `colors`: a measure
 *  has the same one everywhere (reads 0, writes 1). `unit`: what the numbers beside the chart count, as base and names. `most`: it never
 *  needs to be higher. `data`: points of its own, only live ones. */
const CHARTS = {
  ops: { title: "Operations per second", lines: [reads, writes], names: ["Reads", "Writes"], fmt: persec, least: 3 },
  time: { title: "Average response time", lines: [v => each(v[7], v[8]), v => each(v[9], v[10])], names: ["Reads", "Writes"], fmt: v => num(v, v < 10 ? 2 : 0) + " ms", least: 0.03, unit: " ms" },
  kinds: { title: "Operations by kind", lines: [v => v[1], v => v[0], v => v[2], v => v[3], v => v[6]], names: ["Queries", "Inserts", "Updates", "Deletes", "Pipelines"], colors: [0, 2, 3, 1, 4], fmt: persec, least: 3 },
  commands: { title: "Other commands, and failures", lines: [v => v[5], v => v[4], v => v[17]], names: ["Commands", "Next batches", "Failed"], colors: [0, 3, 1], fmt: persec, least: 3 },
  docs: { title: "Documents", lines: [v => v[14], v => v[16]], names: ["Returned", "Written"], fmt: persec, least: 3 },
  seen: { title: "Documents looked at for each returned", lines: [v => v[14] > 0.01 ? v[15] / v[14] : null], names: ["Looked at"], fmt: v => num(v, v < 10 ? 1 : 0), least: 3, help: "Close to 1 is best. A high number means that an index is missing." },
  net: { title: "Network", lines: [v => v[12], v => v[11]], names: ["Out", "In"], colors: [0, 2], fmt: bytesec, least: 3000, bytes: true, unit: "/s" },
  cpu: { title: "Processor", lines: [processor], names: ["Of all cores"], fmt: percent, least: 3, most: 100 },
  memory: { title: "Memory", lines: [v => v[MEMORY] * 1024], names: ["Own memory"], fmt: v => size(v), least: 3e6, bytes: true },
  conns: { title: "Connections", lines: [v => v[CONNS]], names: ["Open"], fmt: v => num(v), least: 3 },
  open: { title: "Open connections", lines: [v => v[CONNS]], names: ["Open"], fmt: v => num(v), least: 3, data: () => D.live },
  slow: { title: "When they ran, and how long they took", names: ["Reads", "Writes"], dots: () => D.each || [] },
  ...CHARTS_OF_FILES,
};
/** The server keeps an hour in steps of 5 seconds, and a day in steps of a minute. */
const RANGES = { live: ["Live", 120, 1], hour15: ["15 min", 900, 5], hour: ["1 hour", 3600, 5], day6: ["6 hours", 21600, 60], day: ["24 hours", 86400, 60] };
const clock = (t, range) => new Date(t).toLocaleTimeString("en", { hour: "2-digit", minute: "2-digit", ...range === "live" ? { second: "2-digit" } : {}, hour12: false });
const colorOf = (c, i) => c.colors?.[i] ?? i;
const seriesOf = (c, range) => c.data ? c.data() : range === "live" ? D.live : D.past[range] || [];
/** The steps of an axis: three or four round numbers. `base`: 1000 for bytes, whose units have to be round too. */
function steps(top) { const unit = [1, 2, 2.5, 5, 10].map(m => m * 10 ** Math.floor(Math.log10(top / 3))).find(s => s * 3 >= top * 0.999); return { unit, max: unit * 3, digits: (String(+unit.toFixed(4)).split(".")[1] || "").length } }
/** Draws the chart in a box, with the points of the range that is chosen. */
function chart(box) {
  const c = CHARTS[box.dataset.chart], svg = $("svg", box), W = svg.clientWidth, H = svg.clientHeight;
  if (!W) return;
  if (c.dots) return dots(box, c, svg, W, H);
  const range = c.data ? "live" : S.range, d = seriesOf(c, range), L = c.unit ? 72 : c.bytes ? 56 : 46, R = W - 6, T = 8, B = H - 22, [, secs, step] = RANGES[range];
  const end = d.at(-1)?.t || Date.now(), start = Math.max(end - secs * 1000, Math.min(d[0]?.t || 0, end - 30000 * Math.min(step, 10)));
  const seen = d.filter(p => p.t >= start), bin = Math.max(1, Math.ceil(seen.length / 240)), mean = [];
  for (let i = 0; i < seen.length; i += bin) {
    const s = seen.slice(i, i + bin), of = f => { const v = s.map(p => f(p.v)).filter(x => x !== null); return v.length ? v.reduce((a, b) => a + b) / v.length : null };
    mean.push({ t: s.at(-1).t, y: c.lines.map(of) });
  }
  const { unit, max: high, digits } = steps(Math.max(c.least, ...mean.flatMap(p => p.y))), max = Math.min(high, c.most || high), x = t => L + (R - L) * (t - start) / (end - start), y = v => B - (B - T) * v / max;
  const label = v => c.bytes ? size(v).replace(/\.0 /, " ") + (c.unit || "") : c.unit ? +v.toFixed(4) + c.unit : c.most ? num(v, digits) + "%" : max >= 10000 ? short(v) : num(v, digits);
  let o = [0, 1, 2, 3].map(i => max * i / 3).map(v => `<path d="M${L} ${y(v)}H${R}" stroke="var(--grid)"/><text x="${L - 8}" y="${y(v) + 4}" text-anchor="end">${label(max === high ? v : Math.round(v))}</text>`).join("");
  [0, .5, 1].forEach((f, k) => o += `<text x="${L + (R - L) * f}" y="${H - 4}" text-anchor="${["start", "middle", "end"][k]}">${clock(start + (end - start) * f, range)}</text>`);
  c.lines.forEach((_, n) => {
    let path = "", wash = "", from = 0, before = null; // what is missing stays a gap, but the past comes in steps of 5 seconds
    const color = `var(--c${colorOf(c, n)})`, close = () => { if (before) wash += `V${B}H${from}Z` };
    for (const p of mean) {
      if (p.y[n] === null) { close(); before = null; continue }
      const px = x(p.t).toFixed(1), py = y(Math.min(p.y[n], max)).toFixed(1), on = before && p.t - before < (range === "live" ? 15000 : 4000 * step * bin);
      if (!on) { close(); from = px; wash += `M${px} ${B}V${py}` }
      path += on ? `L${px} ${py}` : `M${px} ${py}L${px} ${py}`; wash += `L${px} ${py}`; before = p.t;
    }
    close();
    o += `${c.lines.length < 3 ? `<path d="${wash}" fill="${color}" fill-opacity=".09"/>` : ""}<path d="${path}" fill="none" stroke="${color}" stroke-width="2" stroke-linejoin="round" stroke-linecap="round"/>`;
  });
  if (mean.length < 3) o = `<text x="${W / 2}" y="${H / 2}" text-anchor="middle">Collecting data</text>`;
  svg.innerHTML = o + '<path class="x" stroke="var(--muted)"/>' + c.lines.map((_, i) => `<circle class="at" r="4" fill="var(--c${colorOf(c, i)})" stroke="var(--card)" stroke-width="1.5" visibility="hidden"/>`).join("");
  box.plot = { mean, x, y, L, R, T, B, c, range, max };
  const legend = $(".legend", box);
  if (legend) legend.innerHTML = legendOf(c, mean, legend.dataset.full);
  if (box.over != null) hover(box, box.over);
}
/** The names of the lines, each with its last value, and with the mean and the highest of the range on the page Metrics. */
function legendOf(c, mean, full) {
  const all = c.lines.map((_, i) => mean.map(p => p.y[i]).filter(v => v !== null)), show1 = v => v == null ? "–" : c.fmt(v), key = i => `<i class="c${colorOf(c, i)}"></i>${c.names[i]}`;
  if (!full) return all.map((v, i) => `<span>${key(i)} <b>${show1(mean.at(-1)?.y[i])}</b></span>`).join("");
  return `<table><thead><tr><th><span class="hidden">Line</span></th><th class="n">Now</th><th class="n">Mean</th><th class="n">Highest</th></tr></thead><tbody>${all.map((v, i) => `<tr><td>${key(i)}</td><td class="n"><b>${show1(mean.at(-1)?.y[i])}</b></td><td class="n">${show1(v.length ? v.reduce((a, b) => a + b) / v.length : null)}</td><td class="n">${show1(v.length ? Math.max(...v) : null)}</td></tr>`).join("")}</tbody></table>`;
}
/** Shows the values at a place of a chart, `px` from its left. The other charts of the same time show the same moment. */
function hover(box, px) {
  const { mean, x, y, L, R, T, B, c, range, max, spots } = box.plot, tip = $(".tip", box), off = px == null || !(mean || spots).length || px < L - 10 || px > R + 10, line = $(".x", box);
  box.over = off ? null : px; tip.hidden = off;
  if (off) { line?.setAttribute("d", ""); $$(".at", box).forEach(e => e.setAttribute("visibility", "hidden")); return }
  if (spots) return hoverDots(box, px);
  const p = mean.reduce((a, b) => Math.abs(x(b.t) - px) < Math.abs(x(a.t) - px) ? b : a), at = x(p.t);
  line.setAttribute("d", `M${at} ${T}V${B}`);
  $$(".at", box).forEach((e, i) => { e.setAttribute("visibility", p.y[i] === null ? "hidden" : "visible"); e.setAttribute("cx", at); e.setAttribute("cy", y(Math.min(p.y[i] ?? 0, max))) });
  tip.innerHTML = `<b>${clock(p.t, range)}</b>${c.names.map((n, i) => `<div><span><i class="c${colorOf(c, i)}"></i>${n}</span><span>${p.y[i] === null ? "none" : c.fmt(p.y[i])}</span></div>`).join("")}`;
  tip.style.left = Math.max(0, at + 12 + tip.offsetWidth > box.clientWidth ? at - 12 - tip.offsetWidth : at + 12) + "px";
}
/** Single operations: when each one was, and how long it took. */
function dots(box, c, svg, W, H) {
  const all = c.dots(), L = 56, R = W - 8, T = 8, B = H - 22, end = Math.max(Date.now(), ...all.map(p => p.t)), start = Math.min(end - 60000, ...all.map(p => p.t)), { unit, max } = steps(Math.max(10, ...all.map(p => p.y)));
  const x = t => L + (R - L) * (t - start) / (end - start), y = v => B - (B - T) * v / max, when = t => end - start > 86400000 ? new Date(t).toLocaleString("en-GB", { day: "numeric", month: "short", hour: "2-digit", minute: "2-digit" }) : clock(t, end - start < 600000 ? "live" : "");
  svg.innerHTML = [0, 1, 2, 3].map(i => `<path d="M${L} ${y(unit * i)}H${R}" stroke="var(--grid)"/><text x="${L - 8}" y="${y(unit * i) + 4}" text-anchor="end">${took(unit * i * 1000)}</text>`).join("")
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
/** The card of a chart. `full`: with a table of what its lines come to. */
const plot = (k, title = CHARTS[k].title, full = "") => { const c = CHARTS[k]; return `<section class="plot"><h2>${title}</h2>${c.help && full ? `<p class="help">${c.help}</p>` : ""}<div class="chart" data-chart="${k}">${full ? "" : '<div class="legend"></div>'}<div class="draw"><svg role="img" aria-label="${title}: ${c.names.join(", ").toLowerCase()}"></svg><div class="tip" hidden></div></div>${full ? '<div class="legend" data-full="1"></div>' : ""}</div></section>` };
/** A small line without axes, for a tile. */
function spark(f, color = 0) {
  const v = D.live.slice(-60).map(p => f(p.v) ?? 0), most = Math.max(...v, 1e-9), n = v.length - 1, at = (y, i) => `${(100 * i / n).toFixed(1)} ${(27 - 24 * y / most).toFixed(1)}`;
  return n < 2 ? '<svg class="spark" aria-hidden="true"></svg>' : `<svg class="spark" viewBox="0 0 100 28" preserveAspectRatio="none" aria-hidden="true"><path d="M0 28L${v.map(at).join("L")}L100 28Z" fill="var(--c${color})" fill-opacity=".1"/><path d="M${v.map(at).join("L")}" fill="none" stroke="var(--c${color})" stroke-width="1.5" vector-effect="non-scaling-stroke" stroke-linejoin="round"/></svg>`;
}
/** The same moment in all charts that show the same time. */
function point(target, clientX, clientY) {
  const box = target.closest?.(".chart"), at = box && clientX - $("svg", box).getBoundingClientRect().left, whole = !!box && !CHARTS[box.dataset.chart].data && !CHARTS[box.dataset.chart].dots;
  if (box) box.overY = clientY - $("svg", box).getBoundingClientRect().top;
  const share = whole && box.plot ? (at - box.plot.L) / (box.plot.R - box.plot.L) : null;
  for (const c of $$(".chart")) if (c.plot) {
    const also = whole && c !== box && c.plot.mean && !c.plot.c.data && box.contains(target);
    hover(c, c === box ? at : also && share >= 0 && share <= 1 ? c.plot.L + share * (c.plot.R - c.plot.L) : null);
  }
}
