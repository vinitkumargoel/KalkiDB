"use strict";
// The page Overview: how the server is doing, at a glance.

const opsTable = brief => table(["Operation", ...(brief ? [] : ["Collection", "Program"]), ">Running for", ""], D.ops.map(o => { const what = opText(o); return `<tr><td class="cut mono" title="${esc(what)}">${brief ? esc(o.ns) + " " : ""}${esc(what)}</td>${brief ? "" : `<td>${esc(o.ns)}</td><td>${esc(o.appName || "")}</td>`}<td class="n">${num(Number(o.microsecs_running) / 1e6, 1)} s</td><td class="n">${btn("stop", "Stop", "small", o.opid)}</td></tr>` }), "No operation has been running for longer than a second.");
const opText = o => { const { lsid, $db, $clusterTime, cursor, ...c } = o.command || {}, [name, , ...rest] = Object.entries(c).flatMap(([k, v], i) => i ? [[k, v]] : [k, v]); return `${name || o.op} ${rest.length ? show(Object.fromEntries(rest)) : ""}` };
const tiles = () => {
  const p = D.live.at(-1)?.v, n = D.now;
  if (!n) return "";
  const each1 = (time, runs) => { const ms = p && each(time, runs); return ms ? `${num(ms, 2)} ms each` : "None right now" };
  return tile("Reads per second", p ? per(reads(p)) : "–", p ? each1(p[7], p[8]) : "", spark(reads)) + tile("Writes per second", p ? per(writes(p)) : "–", p ? each1(p[9], p[10]) : "", spark(writes, 1))
    + tile("Processor", p ? percent(processor(p)) : "–", `of ${many(n.cores, "core")}`, spark(processor, 2)) + tile("Memory", size(n.all[MEMORY] * 1024), `and ${size(Number(n.file) * 1024)} of file cache`, spark(v => v[MEMORY], 4))
    + tile("Connections", num(n.all[CONNS]), `of ${num(n.most)} allowed`, spark(v => v[CONNS], 3));
};
const up = () => state("ok", `Running for ${span(Number(D.now.up) / 1000)}`);
const hot = () => D.hot ? table(["Collection", "Share of time", ">Reads/s", ">Writes/s"], D.hot.map(h => `<tr><td>${btn("open", esc(h.name), "link", h.name)}</td><td><div class="share"><span>${num(h.share, 1)}%</span><span>${bar(h.share)}</span></div></td><td class="n">${per(h.r)}</td><td class="n">${per(h.w)}</td></tr>`), "Nothing was read or written in the last seconds.") : '<p class="help">Measuring for a few seconds.</p>';
const charts = () => `<div class="two">${plot("ops")}${plot("time")}${plot("net")}${plot("docs")}</div>`;
/** What this server is and how it is set up, in short. */
const deployed = () => facts([["Version", esc(ME.version)], ["Kind", ME.set ? `${D.hello?.isWritablePrimary ? "Primary" : "Member"} of ${esc(ME.set)}` : "Single server"], ["Sign-in", ME.auth ? state("ok", "Required") : state("warn", "Off")], ["Encryption", ME.tls ? state("ok", "On") : '<span class="help">Off</span>'],
  D.maySave && ["Backup", !D.saved ? state("info", "Off") : late() || D.saved.state === "failing" ? state("bad", "Behind") : D.saved.state === "waiting" ? state("info", "Waiting") : state("ok", "Up to date")], D.disk && ["Free disk", `${size(D.disk.fsTotalSize - D.disk.fsUsedSize)} of ${size(D.disk.fsTotalSize)}`], D.used != null && ["Data on the disk", size(D.used)]]);
const role = () => ME.set ? D.hello?.isWritablePrimary ? ` · primary of ${esc(ME.set)}` : ` · member of ${esc(ME.set)}` : "";
const asksAlert = () => D.waits4me?.length ? alert(`<b>${D.waits4me.length === 1 ? "An agent waits" : `${num(D.waits4me.length)} changes wait`} for your approval.</b> Nothing happens until you decide. <a href="#agents">Review</a>`, "warn") : "";
// what the server says of --backupTo
const loadSaved = async () => { D.saved = (await look("admin", { serverStatus: 1, none: true, kalkidb: 1 })).kalkidb?.backup };
const late = () => D.saved && (D.saved.state === "failing" || D.saved.state === "ok" && !D.saved.message && Number(D.saved.secondsBehind) > 300);
const savedAlert = () => late() ? alert(`<b>The backup doesn't get what is new.</b> ${esc(D.saved.message || "")} ${D.saved.savedUpTo ? `It holds everything up to ${since(D.saved.savedUpTo)}.` : "It holds nothing yet."}`) : "";
const savedFact = () => { const b = D.saved; return !b ? state("info", "Off: start with --backupTo to save every change on another disk") : `${b.state === "failing" ? state("bad", esc(b.message)) : b.state === "waiting" ? state("info", esc(b.message)) : state("ok", `Everything up to ${since(b.savedUpTo)}`)}<br><span class="help">In ${esc(b.to)}${b.encrypted ? ", encrypted" : ""}. ${b.fullBackupSince ? "A full backup is being made." : b.lastFullBackup ? `Last full backup ${since(b.lastFullBackup)}.` : "No full backup yet."}</span>` };

V.overview = {
  load: async () => { const past = pollPast(); await Promise.all([look("admin", { hello: 1 }).then(r => D.hello = r), past, pollNow(past), pollOps(), pollTop(), may(loadSlow()), may(loadSaved().then(() => true)).then(r => D.maySave = r), pollWaiting(), loadStoredLine(), loadSizes()]) },
  html: () => head("Overview", `${esc(address())}${role()}${D.now ? ` · <span id="up">${up()}</span>` : ""}`, ranges())
    + (missing().length ? alert(`<b>${many(missing().length, "slow query")} would be faster with an index.</b> The slowest took ${num(Math.max(...missing().map(s => s.max)))} ms. <a href="#slow-queries">Show slow queries</a>`, "warn") : "")
    + `<div id="saved">${savedAlert()}</div><div id="storedalert">${storedAlert()}</div><div id="asks">${asksAlert()}</div><div class="tiles five" id="tiles">${tiles()}</div>${charts()}<div class="most"><section><div class="head"><h2>Busiest collections</h2><a class="more" href="#databases">All databases</a></div><div id="hot">${hot()}</div></section><section><div class="head"><h2>This server</h2><a class="more" href="#server">Settings and log</a></div>${deployed()}<div id="stored">${storedShort()}</div></section></div><section><h2>Running now</h2><div id="ops">${opsTable(true)}</div></section>`,
  tick: n => { const p = S.paused ? [] : [pollNow()]; if (n % 2 === 0) p.push(pollOps()); if (n % 5 === 2) p.push(pollTop()); if (n % 5 === 4 && ME.auth) p.push(pollWaiting()); if (n % 30 === 9) p.push(may(loadSaved()), loadStoredLine()); return [...p, ...pastDue(n)] },
  show: () => { put("up", up()); put("saved", savedAlert()); put("storedalert", storedAlert()); put("stored", storedShort()); put("asks", asksAlert()); put("nwaits", waitCount()); put("tiles", tiles()); put("hot", hot()); put("ops", opsTable(true)); drawCharts() },
};

Object.assign(ACT, {
  stop: a => {
    const o = D.ops.find(o => o.opid == a);
    if (o) ask("Stop this operation?", `<pre>${esc(opText(o).slice(0, 2000))}</pre><p>${esc(o.appName || "The program")} gets an error for it. Nothing it has already written is undone.</p>`, "Stop operation", async () => { await cmd("admin", { killOp: 1, op: o.opid }); await pollOps(); draw(); say("Operation stopped.") });
  },
});
