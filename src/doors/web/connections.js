"use strict";
// The page Connections: how many there are, which programs have them, and what runs now. Its names begin with cx.

/** The program's driver with its version, as `nodejs 6.22.0`: the handshake joins the names of drivers in layers with |. */
const cxDriver = c => [c.driver, c.version].map(s => String(s || "").replace(/\|+[^|]{0,1}$|\|$/, "").replaceAll("|", " ")).join(" ").trim();
function cxNumbers() {
  const n = Number(D.now.all[CONNS]), most = Number(D.now.most), gone = Number(D.now.refused), long = D.ops.length;
  return `<div class="tiles strip">${tile("Open now", num(n), `${percent(100 * n / most)} of ${num(most)} allowed`, meter(100 * n / most))}${tile("Programs", num(new Set(D.conns.map(c => c._id.app)).size), "by the name they give")}${tile("Opened", num(D.now.made), "since the server started")}${tile("Refused", num(gone), gone ? '<span class="cx-gone">there were too many at once</span>' : "none turned away")}${tile("Running long", num(long), long ? `the longest for ${cxLong(D.ops[0])}` : "nothing takes over a second")}</div>`;
}
const cxLong = o => { const s = Number(o.microsecs_running) / 1e6; return s < 60 ? `${num(s, 1)} s` : span(s) };
function cxPrograms() {
  const most = Math.max(1, ...D.conns.map(c => c.n));
  return D.conns.length ? `<ul class="cx-programs">${D.conns.map(({ _id: c, n }) => `<li>${face(c.app || "?")}<div><div><b class="cut" title="${esc(c.app || "")}">${esc(plain(c.app || "Unnamed"))}</b><span>${num(n)}</span></div>${bar(100 * n / most)}<p class="help cut">${[c.from && `<code>${esc(c.from)}</code>`, esc(plain(cxDriver(c)))].filter(Boolean).join(" · ")}</p></div></li>`).join("")}</ul>` : empty("connections", "No program is connected", "This page itself doesn't count.", btn("connect", "Connect a program"));
}
const CX_WRITES = /^(insert|update|delete|findAndModify|bulkWrite)$/;
function cxRunning() {
  return table(["Operation", "Program", ">Running for", ""], D.ops.map(o => {
    const what = opText(o), [name] = what.split(" "), secs = Number(o.microsecs_running) / 1e6;
    return `<tr><td class="cx-what"><div><span class="q-op ${CX_WRITES.test(name) ? "w" : "r"}">${esc(name)}</span><code class="cut" title="${esc(what)}">${esc(what.slice(name.length + 1))}</code></div><p class="help">${esc(o.ns)}</p></td><td>${esc(o.appName || "Unnamed")}</td><td class="n">${secs >= 10 ? state("warn", cxLong(o)) : cxLong(o)}</td><td class="n">${btn("stop", "Stop", "small", o.opid)}</td></tr>`;
  }), "Nothing has been running for longer than a second.", "cx-running");
}
V.connections = {
  load: async () => { D.shy = null; try { const past = S.range === "live" ? pollPast() : null; await Promise.all([past, pollNow(past), pollConns(), pollOps()]) } catch (e) { if (e.code !== 13) throw e; D.shy = e } },
  html: () => head("Connections", "The programs that use this server, and what they have it do right now.", btn("connect", sign("connections") + "Connect a program", "main"))
    + (D.shy ? alert(explained(D.shy), "info") : `<div id="cx-numbers">${cxNumbers()}</div><div class="cx-cols"><div>${card("Open connections", drawing("open"), { right: '<a class="more" href="#metrics">All metrics</a>', cls: "cx-open" })}${card("Running now", `<div id="cx-running">${cxRunning()}</div>`, { help: "Operations that have taken over a second." })}</div>${card("Programs", `<div id="cx-programs">${cxPrograms()}</div>`, { foot: "<span>A program names itself with <code>appName</code> in its address.</span>" })}</div>`),
  tick: n => D.shy ? [] : [pollNow(), ...n % 2 ? [] : [pollOps()], ...n % 5 ? [] : [pollConns()]],
  show: () => { put("cx-numbers", cxNumbers()); put("cx-programs", cxPrograms()); put("cx-running", cxRunning()); $$(".chart").forEach(chart) },
};
