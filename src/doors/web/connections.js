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
  return D.conns.length ? `<ul class="cx-programs">${D.conns.map(({ _id: c, n }) => `<li><button type="button" data-act="cxprogram" data-arg="${esc(c.app || "")}">${face(c.app || "?")}<div><div><b class="cut" title="${esc(c.app || "")}">${esc(plain(c.app || "Unnamed"))}</b><span>${num(n)}</span></div>${bar(100 * n / most)}<p class="help cut">${[c.from && `<code>${esc(c.from)}</code>`, esc(plain(cxDriver(c)))].filter(Boolean).join(" · ")}</p></div></button></li>`).join("")}</ul>` : empty("connections", "No program is connected", "This page itself doesn't count.", btn("connect", "Connect a program"));
}
const CX_WRITES = /^(insert|update|delete|findAndModify|bulkWrite)$/;
/** The operations that are selected, by their number. */
const cxPicked = new Set();
const cxName = o => o.appName || "Unnamed";
function cxRunning() {
  const all = new Set(D.ops.map(o => String(o.opid))); for (const id of cxPicked) if (!all.has(id)) cxPicked.delete(id);
  const box = (id, on, name) => `<label class="cx-box"><input type="checkbox" data-act="cxpick" data-arg="${esc(id)}" aria-label="${name}" ${on ? "checked" : ""}></label>`;
  return (D.ops.length ? table([`<th class="cx-first">${box("all", cxPicked.size === all.size, "Select all")}</th>`, "Operation", "Program", ">Running for", ""], D.ops.map(o => {
    const what = opText(o), [name] = what.split(" "), secs = Number(o.microsecs_running) / 1e6;
    return `<tr class="${cxPicked.has(String(o.opid)) ? "on" : ""}"><td class="cx-first">${box(o.opid, cxPicked.has(String(o.opid)), "Select this operation")}</td><td class="cx-what"><button type="button" class="cx-open1" data-act="cxop" data-arg="${esc(o.opid)}"><span class="q-op ${CX_WRITES.test(name) ? "w" : "r"}">${esc(name)}</span><code class="cut" title="${esc(what)}">${esc(what.slice(name.length + 1))}</code></button><p class="help">${esc(o.ns)}</p></td><td>${esc(cxName(o))}</td><td class="n">${secs >= 10 ? state("warn", cxLong(o)) : cxLong(o)}</td><td class="n">${btn("stop", "Stop", "small", o.opid)}</td></tr>`;
  }), "", "cx-running") : '<p class="help cx-none">Nothing has been running for longer than a second.</p>') + pickBar(cxPicked.size, "operation", btn("cxstop", "Stop", "danger small"), "cxnone");
}

// ---- one program, in the panel ----
/** `app`: the program, `all`: its connections, the busy ones first. */
const CX = { app: null, all: null };
const cxOpen = id => !side.hidden && $("#" + id);
async function cxLoad() {
  const of = CX.app, all = await list("admin", { aggregate: 1, pipeline: [{ $currentOp: { allUsers: true, idleConnections: true } }, { $match: { client: { $exists: true }, appName: of || { $in: [null, ""] } } }, { $sort: { active: -1, microsecs_running: -1, connectionId: 1 } }, { $limit: 500 }], cursor: { batchSize: 500 } });
  if (CX.app === of) CX.all = all;
}
function cxProgram() {
  const all = CX.all;
  if (!all) return soon();
  if (!all.length) return '<p class="help">It has no connection any more.</p>';
  const busy = all.filter(o => o.active), c = all[0], m = c.clientMetadata || {}, users = [...new Set(all.flatMap(o => (o.effectiveUsers || []).map(u => `${u.user}@${u.db}`)))], q = encodeURIComponent(CX.app), from = [...new Set(all.map(o => String(o.client).replace(/:\d+$/, "")))];
  return `<div class="tiles strip cx-two">${tile("Connections", num(all.length), all.length === 500 ? "the first ones" : (all.length * 100 < Number(D.now.most) ? "under 1%" : percent(100 * all.length / Number(D.now.most))) + " of the limit")}${tile("Busy now", num(busy.length), busy.length ? `the longest for ${cxLong(busy[0])}` : "all are waiting for work")}</div>
${facts([["From", from.slice(0, 4).map(a => `<code>${esc(a)}</code>`).join(", ") + (from.length > 4 ? ` and ${num(from.length - 4)} more` : "")], users.length && ["Signed in as", esc(plain(users.slice(0, 4).join(", ")))], m.driver?.name && ["Driver", esc(plain(cxDriver({ driver: m.driver.name, version: m.driver.version })))], m.platform && ["Runs on", esc(plain(String(m.platform).split("|")[0]))]])}
${CX.app ? `<div class="row"><a class="btn small" href="#slow-queries/?text=${q}">Its slow queries</a><a class="btn small" href="#logs/?is=${encodeURIComponent(JSON.stringify([["appName", "is", CX.app]]))}">Its log lines</a></div>` : '<p class="help">A program without a name can\'t be told from others like it. Add <code>appName</code> to its address.</p>'}
<section><h3>Connections</h3><ul class="cx-each">${all.slice(0, 100).map(o => `<li><span class="cx-dot ${o.active ? "cx-busy" : ""}"></span><div><p><b>${esc(o.connectionId)}</b> <code>${esc(o.client)}</code></p>${o.active ? `<p class="cut"><code title="${esc(opText(o))}">${esc(opText(o))}</code></p>` : ""}</div>${o.active ? `<span>${cxLong(o)}</span>${Number(o.microsecs_running) > 1e6 ? btn("cxop", "Look", "small", o.opid) : ""}` : '<span class="help">Idle</span>'}</li>`).join("")}</ul>${all.length > 100 ? `<p class="help">And ${num(all.length - 100)} more.</p>` : ""}</section>`;
}
/** One operation that is running, with all that is known about it. It stays when it has ended, so that one can read on. */
let cxOne = null;
function cxOperation() {
  const now = D.ops.find(o => o.opid === cxOne.opid); if (now) cxOne = now;
  const o = cxOne, { lsid, $db, $clusterTime, ...c } = o.command || {}, slow = D.slow.find(g => g.ns === o.ns && g.first.appName === o.appName && g.what === opText(o).split(" ")[0]);
  return `${now ? `<div class="cx-run"><b>${cxLong(o)}</b><span class="help">running</span>${btn("stop", "Stop", "danger small", o.opid)}</div>` : alert("<b>It has ended.</b> This is how it was when it was last seen.", "info")}
${codeBox(esc(o.ns), show(c, true), paint(show(c, true)))}
${facts([["Program", o.appName ? `<button type="button" class="link" data-act="cxprogram" data-arg="${esc(o.appName)}">${esc(o.appName)}</button>` : "Unnamed"], ["Address", `<code>${esc(o.client)}</code>`], o.effectiveUsers?.[0] && ["User", esc(o.effectiveUsers[0].user)], ["Connection", esc(o.connectionId)], o.planSummary && ["Plan", `<code>${esc(o.planSummary)}</code>${/^COLLSCAN/.test(o.planSummary) ? ' <span class="help">reads the whole collection</span>' : ""}`], ["Waits for a lock", o.waitingForLock ? state("warn", "Yes") : "No"], c.maxTimeMS && ["Ends at the latest", `after ${took(1000 * Number(c.maxTimeMS))}`]])}
${slow ? `<div class="row"><a class="btn small" href="#slow-queries/${slow.id}">Why it is slow</a></div>` : ""}`;
}
Object.assign(ACT, {
  cxprogram: async (app, b) => { Object.assign(CX, { app, all: null }); openSide(esc(plain(app || "Unnamed")), `<div id="cx-program" class="col">${cxProgram()}</div>`, b, { cls: "cx-side" }); await cxLoad(); put("cx-program", cxProgram()) },
  cxop: async (id, b) => { const o = D.ops.find(o => o.opid == id) || CX.all?.find(o => o.opid == id); if (!o) return; cxOne = o; openSide("Running operation", `<div id="cx-op" class="col">${cxOperation()}</div>`, b, { cls: "cx-side" }); if (!D.slow.length) { await may(loadSlow()); put("cx-op", cxOperation()) } },
  cxpick: id => { const all = D.ops.map(o => String(o.opid)); if (id === "all") { const none = cxPicked.size === all.length; cxPicked.clear(); if (!none) all.forEach(o => cxPicked.add(o)) } else if (!cxPicked.delete(id)) cxPicked.add(id); put("cx-running", cxRunning()) },
  cxnone: () => { cxPicked.clear(); put("cx-running", cxRunning()) },
  cxstop: () => {
    const all = D.ops.filter(o => cxPicked.has(String(o.opid)));
    if (all.length) ask(`Stop ${many(all.length, "operation")}?`, `<ul class="cx-stops">${all.slice(0, 8).map(o => `<li><code class="cut">${esc(opText(o))}</code><span class="help">${esc(cxName(o))}, for ${cxLong(o)}</span></li>`).join("")}</ul>${all.length > 8 ? `<p class="help">And ${num(all.length - 8)} more.</p>` : ""}<p>Their programs get an error. Nothing they have already written is undone.</p>`, "Stop them", async () => {
      const done = await Promise.all(all.map(o => may(cmd("admin", { killOp: 1, op: o.opid })))), n = done.filter(Boolean).length;
      cxPicked.clear(); await pollOps(); draw(); say(n === all.length ? `${many(n, "operation")} stopped.` : `${num(n)} of ${num(all.length)} stopped.`);
    }, "danger");
  },
});
V.connections = {
  load: async () => { D.shy = null; try { const past = S.range === "live" ? pollPast() : null; await Promise.all([past, pollNow(past), pollConns(), pollOps()]) } catch (e) { if (e.code !== 13) throw e; D.shy = e } },
  html: () => head("Connections", "The programs that use this server, and what they have it do right now.", btn("connect", sign("connections") + "Connect a program", "main"))
    + (D.shy ? alert(explained(D.shy), "info") : `<div id="cx-numbers">${cxNumbers()}</div><div class="cx-cols"><div>${card("Open connections", drawing("open"), { right: '<a class="more" href="#metrics">All metrics</a>', cls: "cx-open" })}${card("Running now", `<div id="cx-running">${cxRunning()}</div>`, { help: "Operations that have taken over a second." })}</div>${card("Programs", `<div id="cx-programs">${cxPrograms()}</div>`, { foot: "<span>A program names itself with <code>appName</code> in its address.</span>" })}</div>`),
  tick: n => D.shy ? [] : [pollNow(), ...n % 2 ? [] : [pollOps()], ...n % 5 ? [] : [pollConns()], ...n % 3 || !cxOpen("cx-program") ? [] : [may(cxLoad())]],
  show: () => { put("cx-numbers", cxNumbers()); put("cx-programs", cxPrograms()); put("cx-running", cxRunning()); if (cxOpen("cx-program")) put("cx-program", cxProgram()); if (cxOpen("cx-op")) put("cx-op", cxOperation()); $$(".chart").forEach(chart) },
};
