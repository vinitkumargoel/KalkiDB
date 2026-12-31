"use strict";
// The page Overview, the first one after signing in: how programs reach this server, what it does right now, whether all is well, and what
// is stored in it.

/** `chart`: the one that is open. `dbs`: the largest databases with their sizes. `set`: the members of the replica set. `top`: when each
 *  collection was used, at the last look; `hot`: the busiest since the one before, `secs` ago. `stopped`: when the charts were paused. */
const OV = { chart: "ops", dbs: [], set: null, top: null, hot: null, secs: 0, stopped: null };
const OV_MOST = 5;
/** The numbers above the chart, each of which opens its own: name, value of a point, how it reads, the colour of its line. */
const OV_NUMBERS = {
  ops: ["Operations", v => reads(v) + writes(v), v => persec(v), 0],
  time: ["Response time", v => each(v[7] + v[9], v[8] + v[10]), v => CHARTS.time.fmt(v), 0],
  requests: ["File requests", v => v[0] + v[1], v => persec(v), 0],
  net: ["Network", v => v[11] + v[12], v => bytesec(v), 0],
  conns: ["Connections", v => v[CONNS], v => num(v), 0],
  cpu: ["Processor", v => processor(v), v => percent(v), 0],
  memory: ["Memory", v => v[MEMORY] * 1024, v => size(v), 0],
};
/** Requests for files are there only when programs can make them, and when the user may see them. */
const ovNumbers = () => Object.keys(OV_NUMBERS).filter(k => k !== "requests" || ME.s3Port && O.d?.traffic);

// ---- pieces that other pages show too ----
const opsTable = brief => table(["Operation", ...(brief ? [] : ["Collection", "Program"]), ">Running for", ""], D.ops.map(o => { const what = opText(o); return `<tr><td class="cut mono" title="${esc(what)}">${brief ? esc(o.ns) + " " : ""}${esc(what)}</td>${brief ? "" : `<td>${esc(o.ns)}</td><td>${esc(o.appName || "")}</td>`}<td class="n">${num(Number(o.microsecs_running) / 1e6, 1)} s</td><td class="n">${btn("stop", "Stop", "small", o.opid)}</td></tr>` }), "No operation has been running for longer than a second.");
const opText = o => { const { lsid, $db, $clusterTime, cursor, ...c } = o.command || {}, [name, , ...rest] = Object.entries(c).flatMap(([k, v], i) => i ? [[k, v]] : [k, v]); return `${name || o.op} ${rest.length ? show(Object.fromEntries(rest)) : ""}` };
const up = () => state("ok", `Running for ${span(Number(D.now.up) / 1000)}`);
const role = () => ME.set ? D.hello?.isWritablePrimary ? ` · primary of ${esc(ME.set)}` : ` · member of ${esc(ME.set)}` : "";
// what the server says of --backupTo
const loadSaved = async () => { D.saved = (await look("admin", { serverStatus: 1, none: true, kalkidb: 1 })).kalkidb?.backup };
const late = () => D.saved && (D.saved.state === "failing" || D.saved.state === "ok" && !D.saved.message && Number(D.saved.secondsBehind) > 300);
const savedFact = () => { const b = D.saved; return !b ? state("info", "Off: start with --backupTo to save every change on another disk") : `${b.state === "failing" ? state("bad", esc(b.message)) : b.state === "waiting" ? state("info", esc(b.message)) : state("ok", `Everything up to ${since(b.savedUpTo)}`)}<br><span class="help">In ${esc(b.to)}${b.encrypted ? ", encrypted" : ""}. ${b.fullBackupSince ? "A full backup is being made." : b.lastFullBackup ? `Last full backup ${since(b.lastFullBackup)}.` : "No full backup yet."}</span>` };

// ---- what it needs ----
async function loadOverview() {
  const past = pollPast();
  await Promise.all([look("admin", { hello: 1 }).then(r => D.hello = r), past, pollNow(past), pollOps(), pollTop(), may(loadSlow()), may(loadSaved().then(() => true)).then(r => D.maySave = r),
    pollWaiting(), loadStoredLine(), may(loadBuckets()), loadSizes().then(loadLargest), loadMembers()]);
  if (!ovNumbers().includes(OV.chart)) OV.chart = "ops";
}
const ownDbs = () => (D.sizes || []).filter(d => !HIDDEN.has(d.name)).sort((a, b) => Number(b.sizeOnDisk) - Number(a.sizeOnDisk));
async function loadLargest() { OV.dbs = await Promise.all(ownDbs().slice(0, OV_MOST).map(async d => ({ ...d, stats: await may(look(d.name, { dbStats: 1 })) }))) }
const loadMembers = async () => OV.set = ME.set ? await may(look("admin", { replSetGetStatus: 1 })) : null;
/** Which collections took the most time since the last look. */
async function pollTop() {
  const t = (await look("admin", { top: 1 })).totals, now = performance.now(), before = OV.top;
  OV.top = { t, now };
  if (!before) return;
  const secs = (now - before.now) / 1000, zero = { time: 0, count: 0 }, all = [];
  for (const [name, x] of Object.entries(t)) {
    if (name === "note" || /^(admin|config|local|kalkidb_files)\.|\.system\./.test(name)) continue; // the server's own: mostly this page asking
    const was = before.t[name] || {}, d = (k, f) => Math.max(0, Number(x[k][f]) - Number((was[k] || zero)[f])), count = d("total", "count"), time = d("total", "time");
    if (count) all.push({ name, time, each: time / count, r: d("readLock", "count") / secs, w: d("writeLock", "count") / secs });
  }
  const sum = all.reduce((s, h) => s + h.time, 0) || 1;
  OV.secs = secs;
  OV.hot = all.sort((a, b) => b.time - a.time).slice(0, 8).map(h => ({ ...h, share: 100 * h.time / sum }));
}

// ---- how to reach it ----
/** What stands there is short, without what follows the port; what is copied is whole. */
const ovAddress = (name, text) => `<div class="ov-address"><span>${name}</span><code class="cut" title="${esc(text)}">${esc(text.replace(/\/(\?.*)?$/, "")).replace("mongodb://", "<span>mongodb://</span>")}</code><button type="button" class="link" data-act="copy" data-arg="${esc(text)}" aria-label="Copy the address for ${name}">Copy</button></div>`;
const ovAddresses = () => `<div class="ov-addresses">${ovAddress("MongoDB", uri(""))}${ME.s3Port ? ovAddress("S3", s3Url()) : `<div class="ov-address"><span>S3</span><span>Off</span>${btn("s3use", "Turn on", "link")}</div>`}</div>`;

// ---- the numbers and their chart ----
const ovRange = k => CHARTS[k].data ? "live" : S.range;
const ovPoints = k => { const all = seriesOf(CHARTS[k], S.range), from = (all.at(-1)?.t || 0) - RANGES[ovRange(k)][1] * 1000; return all.filter(p => p.t >= from) };
/** The present value of a number, the highest of the time that is shown, and its line. */
function ovNumber(k) {
  const [, f, fmt, color] = OV_NUMBERS[k], all = ovPoints(k).map(p => f(p.v)), had = all.filter(v => v !== null), now = all.at(-1);
  return [now == null ? "–" : fmt(now), ovRange(k) !== S.range ? "Live only" : had.length > 2 ? `Peak ${fmt(Math.max(...had))}` : "Collecting data", ovSpark(all, color)];
}
function ovSpark(all, color) {
  const n = Math.ceil(all.length / 60), v = all.map(x => x ?? 0).filter((_, i) => (all.length - 1 - i) % n === 0), most = Math.max(...v, 1e-9), at = (y, i) => `${(100 * i / (v.length - 1)).toFixed(1)} ${(23 - 21 * y / most).toFixed(1)}`;
  return v.length < 3 ? "" : `<path d="M0 24L${v.map(at).join("L")}L100 24Z" fill="var(--c${color})" fill-opacity=".1"/><path d="M${v.map(at).join("L")}" fill="none" stroke="var(--c${color})" stroke-width="1.5" vector-effect="non-scaling-stroke" stroke-linejoin="round"/>`;
}
const ovStrip = () => `<div class="tiles ov-numbers" role="group" aria-label="What the chart shows">${ovNumbers().map(k => { const [now, peak, line] = ovNumber(k); return `<button type="button" data-act="ovchart" data-arg="${k}" aria-pressed="${k === OV.chart}"><span>${OV_NUMBERS[k][0]}</span><b>${now}</b><span>${peak}</span><svg viewBox="0 0 100 24" preserveAspectRatio="none" aria-hidden="true">${line}</svg></button>` }).join("")}</div>`;
/** Only what is in them changes, so that a number that has the focus keeps it. */
const showNumbers = () => $$(".ov-numbers button").forEach(b => { const [now, peak, line] = ovNumber(b.dataset.arg); b.children[1].textContent = now; b.children[2].textContent = peak; b.children[3].innerHTML = line });
/** Of what time the chart is, when that isn't what one would think. */
function ovNote() {
  if (S.paused && S.range === "live" && OV.stopped) return `Paused at ${clock(OV.stopped, "live")}`;
  if (ovRange(OV.chart) !== S.range) return "Only live: the server keeps no past of this";
  const first = D.past[S.range]?.[0]?.t ?? Date.now() - Number(D.now?.up || 0), [, secs, step] = RANGES[S.range];
  return S.range === "live" ? "" : [first > Date.now() - secs * 1000 + 2000 * step && `Recording since ${chartTime(first, "")}`, step === 60 ? "Each point is the mean of a minute" : step === 900 && "Each point is the mean of 15 minutes"].filter(Boolean).join(". ");
}
const ovChart = () => { const c = CHARTS[OV.chart]; return `<div class="chart" data-chart="${OV.chart}"><div class="ov-legend"><div class="legend"></div><span class="help" id="ovnote">${ovNote()}</span><a class="more" href="#metrics">All metrics</a></div><div class="draw"><svg role="img" aria-label="${c.title}: ${c.names.join(", ").toLowerCase()}"></svg><div class="tip" hidden></div></div></div>` };

// ---- is all well? ----
/** Each as [kind, name, what is so, where it leads, how full]. Kinds "bad" and "warn" ask for something, "off" is a choice. An action begins with "!". */
function ovChecks() {
  const all = [], slow = missing(), disk = D.disk, full = disk && 100 * Number(disk.fsUsedSize) / Number(disk.fsTotalSize), n = D.waits4me?.length, holds = ownDbs().length || O.d?.buckets.length;
  if (n) all.push(["warn", "Agents", n === 1 ? "A change waits for your approval" : `${num(n)} changes wait for your approval`, "#agents"]);
  all.push(slow.length ? ["warn", "Queries", `${many(slow.length, "slow query")} would be faster with an index`, "#slow-queries"] : ["ok", "Queries", D.slow.length ? "All slow queries have an index" : "No slow queries", "#slow-queries"]);
  if (D.now && D.now.all[CONNS] > 0.8 * Number(D.now.most)) all.push(["warn", "Connections", `${num(D.now.all[CONNS])} of ${num(D.now.most)} allowed are open`, "#connections"]);
  if (disk) all.push([full >= 95 ? "bad" : full >= 85 ? "warn" : "ok", "Disk", `${size(disk.fsTotalSize - disk.fsUsedSize)} free of ${size(disk.fsTotalSize)}`, "#server", full]);
  if (O.d?.buckets.length) { const [ill, ...more] = storeIlls(); all.push(ill ? [ill[1], "File storage", `${ill[0]}: ${ill[2][0].toLowerCase() + ill[2].slice(1)}${more.length ? `, and ${num(more.length)} more` : ""}`, "!storage"] : ["ok", "File storage", "No damage found", "!storage"]) }
  if (D.maySave) { const b = D.saved; all.push(!b ? ["off", "Backup", holds ? "Off, so nothing is backed up" : "Off", "#server"] : late() || b.state === "failing" ? ["bad", "Backup", b.savedUpTo ? `Behind, last saved ${since(b.savedUpTo)}` : "Holds nothing yet", "#server"] : b.state === "waiting" ? ["off", "Backup", "Waiting", "#server"] : ["ok", "Backup", `Everything up to ${since(b.savedUpTo)}`, "#server"]) }
  if (ME.set) { const m = OV.set?.members, ill = m?.filter(x => x.health !== 1 && !x.self).length; all.push(!m ? ["warn", "Replication", "The set has not been started, or can't be seen", "#replication"] : !m.some(x => x.stateStr === "PRIMARY") ? ["bad", "Replication", "No primary: nothing can be written", "#replication"] : ill ? ["warn", "Replication", `${num(ill)} of ${many(m.length, "member")} can't be reached`, "#replication"] : ["ok", "Replication", m.length === 1 ? "The one member is healthy" : `All ${num(m.length)} members are healthy`, "#replication"]) }
  else all.push(["off", "Replication", "Off, this is a single server", "#replication"]);
  all.push(!ME.auth ? ["warn", "Security", "Sign-in is off: whoever can connect may change everything", "#users"] : [ME.tls ? "ok" : "off", "Security", ME.tls ? "Sign-in and encryption are on" : "Sign-in is on, encryption is off", "#server"]);
  const rank = k => ["bad", "warn", "ok", "off"].indexOf(k);
  return all.sort((a, b) => rank(a[0]) - rank(b[0]));
}
const ovIlls = () => ovChecks().filter(c => c[0] === "bad" || c[0] === "warn");
const ovState = () => { const n = ovIlls(); return n.length ? state(n[0][0], n.length === 1 ? "1 needs attention" : `${num(n.length)} need attention`) : state("ok", "No problems") };
const ovHealth = () => `<div class="head"><h2>Health</h2>${ovState()}</div><div class="ov-checks">${ovChecks().map(([kind, name, what, to, full]) => { const act = to[0] === "!", tag = act ? "button" : "a"; return `<${tag} class="ov-check" ${act ? `type="button" data-act="${to.slice(1)}"` : `href="${to}"`}><span class="ov-mark ${kind}">${icon(kind === "off" ? "info" : kind)}</span><span><b>${name}</b><span>${what}</span>${full == null ? "" : meter(full)}</span>${sign("next")}</${tag}>` }).join("")}</div>`;

// ---- what is stored ----
const ovSize = (bytes, sum) => `<div class="ov-size" title="${num(100 * bytes / sum)}% of all"><span class="ov-track">${bytes ? bar(100 * bytes / sum) : ""}</span><span>${size(bytes)}</span></div>`;
const ovRow = (act, name, kind, cells) => `<tr data-act="${act}" data-arg="${esc(name)}" tabindex="0"><td class="cut"><span class="named">${sign(kind)}<b class="cut">${esc(name)}</b></span></td>${cells.map(c => `<td class="n">${c}</td>`).join("")}</tr>`;
function ovDatabases() {
  const all = ownDbs(), sum = all.reduce((n, d) => n + Number(d.sizeOnDisk), 0) || 1;
  return `<section><div class="head"><div><h2>Databases</h2>${all.length ? `<p><a class="more" href="#databases">${many(all.length, "database")}, ${size(sum)}</a></p>` : ""}</div>${all.length ? btn("newcoll", sign("plus") + "New collection") : ""}</div>${D.sizes === null ? '<p class="help">Your user may not see the sizes of the databases. <a href="#collections">Collections</a></p>'
    : all.length ? table(["Name", ">Collections", ">Documents", ">Size"], OV.dbs.map(d => ovRow("ovdb", d.name, "databases", [d.stats ? num(d.stats.collections) : "", d.stats ? num(d.stats.objects) : "", ovSize(Number(d.sizeOnDisk), sum)])), "", "wideonly ov-table")
    : empty("databases", "No databases yet", "A database appears with its first collection of documents. Make one here, or let a program do it.", btn("newcoll", sign("plus") + "New collection", "main"))}</section>`;
}
function ovBuckets() {
  const all = [...O.d?.buckets || []].sort((a, b) => Number(b.bytes || 0) - Number(a.bytes || 0)), sum = all.reduce((n, b) => n + Number(b.bytes || 0), 0) || 1;
  return `<section id="stored"><div class="head"><div><h2>Buckets</h2>${all.length ? `<p><a class="more" href="#buckets">${many(all.length, "bucket")}, ${storeCounts() ? size(storedBytes()) : "counting"}</a></p>` : ""}</div>${all.length && F.writes ? btn("newbucket", sign("plus") + "New bucket") : ""}</div>${!O.d ? '<p class="help">Your user may not see stored files.</p>'
    : all.length ? table(["Name", ">Files", ">Size"], all.slice(0, OV_MOST).map(b => ovRow("storebucket", b.name, "buckets", [b.files == null ? "Counting" : num(b.files), ovSize(Number(b.bytes || 0), sum)])), "", "wideonly ov-table")
    : empty("buckets", "No buckets yet", `A bucket holds files, such as images, videos and backups. ${ME.s3Port ? "Programs store them with S3's protocol." : "You can store them here now, and programs can once S3 is on."}`, F.writes ? btn("newbucket", sign("plus") + "New bucket") : "")}</section>`;
}

// ---- what is busy ----
const ovSecs = () => `By the time the server spent on them${OV.hot ? ` in the last ${span(OV.secs)}` : ""}`;
const ovHot = () => !OV.hot ? '<p class="help">Measuring for a few seconds.</p>' : !OV.hot.length ? '<p class="help">No collection was used in the last seconds.</p>'
  : table(["Collection", "Share of time", ">Average time", ">Reads", ">Writes"], OV.hot.map(h => `<tr data-act="open" data-arg="${esc(h.name)}" tabindex="0"><td class="cut"><span class="named">${sign("collections")}<b class="cut" title="${esc(h.name)}"><span>${esc(refs(h.name)[0])}.</span>${esc(refs(h.name)[1])}</b></span></td><td><div class="share"><span>${num(h.share, 1)}%</span><span class="ov-track">${bar(h.share)}</span></div></td><td class="n">${h.each < 10 ? "under 0.01" : num(h.each / 1000, h.each < 10000 ? 2 : 0)} ms</td><td class="n">${per(h.r)}/s</td><td class="n">${per(h.w)}/s</td></tr>`), "", "wideonly ov-table ov-hot");
/** What has run for longer than a second, only while there is such a thing. */
const ovRunning = () => D.ops.length ? `<section><div class="head"><h2>Running now</h2><a class="more" href="#connections">Connections</a></div>${opsTable(true)}</section>` : "";

// ---- the page ----
/** Puts new content somewhere without taking the focus from who uses the keyboard there. */
function ovPut(id, html) {
  const e = $("#" + id), at = document.activeElement, had = e?.contains(at) && at !== e ? ["data-act", "data-arg", "href"].filter(a => at.hasAttribute(a)).map(a => `[${a}="${CSS.escape(at.getAttribute(a))}"]`).join("") : "";
  put(id, html);
  if (had && !at.isConnected) $(had, e)?.focus({ preventScroll: true });
}
const ovFresh = () => D.sizes && !ownDbs().length && O.d && !O.d.buckets.length;
V.overview = {
  load: loadOverview,
  html: () => {
    const now = `<section class="ov-now${ovIlls().length ? " ill" : ""}">${ovStrip()}<div class="ov-chart" id="ovchart">${ovChart()}</div><div class="ov-health" id="health">${ovHealth()}</div></section>`, stored = `<div class="ov-half">${ovDatabases()}${ovBuckets()}</div>`;
    return `<div class="ov-head">${head("Overview", `KalkiDB ${esc(ME.version)}${role()}${D.now ? ` · <span id="up">${up()}</span>` : ""}`, ranges())}${ovAddresses()}</div>` + (ovFresh() ? stored + now : now + stored)
      + `<div id="ops">${ovRunning()}</div><section><div class="head"><div><h2>Busiest collections</h2><p id="ovsecs">${ovSecs()}</p></div></div><div id="hot">${ovHot()}</div></section>`;
  },
  tick: n => {
    const p = S.paused ? [] : [pollNow()];
    if (n % 2 === 0) p.push(pollOps());
    if (n % 5 === 2) p.push(pollTop());
    if (n % 5 === 4 && ME.auth) p.push(pollWaiting());
    if ((n % 5 === 1 || O.live.length < 4) && ME.s3Port && O.d && !S.paused) p.push(may(pollStored()));
    if (n % 30 === 9) p.push(may(loadSaved()), loadStoredLine(), loadMembers());
    return [...p, ...pastDue(n)];
  },
  show: () => {
    OV.stopped = S.paused ? OV.stopped || D.live.at(-1)?.t : null;
    put("up", up()); put("nwaits", waitCount()); ovPut("health", ovHealth()); $(".ov-now").classList.toggle("ill", !!ovIlls().length);
    ovPut("hot", ovHot()); ovPut("ops", ovRunning()); put("ovsecs", ovSecs()); put("ovnote", ovNote());
    if (!S.paused || S.range !== "live") showNumbers();
    drawCharts();
  },
};
Object.assign(ACT, {
  ovchart: k => { OV.chart = k; $$(".ov-numbers button").forEach(b => b.setAttribute("aria-pressed", b.dataset.arg === k)); $("#ovchart").innerHTML = ovChart(); $$("#ovchart .chart").forEach(chart) },
  ovdb: name => { location.hash = hrefTo("databases", name) },
  stop: a => {
    const o = D.ops.find(o => o.opid == a);
    if (o) ask("Stop this operation?", `<pre>${esc(opText(o).slice(0, 2000))}</pre><p>${esc(o.appName || "The program")} gets an error for it. Nothing it has already written is undone.</p>`, "Stop operation", async () => { await cmd("admin", { killOp: 1, op: o.opid }); await pollOps(); draw(); say("Operation stopped.") });
  },
});
