"use strict";
// The page Replication: the members of the replica set and how far behind they are, and what changes the set: begin it, add and remove
// members, choose the primary. Every change goes to the primary as replSetReconfig, replSetStepDown or replSetStepUp, and asks first where
// it can interrupt writes.

(() => {
const MOST_VOTERS = 7;
/** How far each member was behind at the last looks, since the page was opened: name to a list of seconds. */
const LAGS = new Map(), LOOKS = 40;
async function loadReplication() {
  const was = { set: D.set, conf: D.conf, router: false, fresh: false, oplog: null };
  if (!ME.set) { was.set = was.conf = null; was.router = (await may(look("admin", { hello: 1 })))?.msg === "isdbgrid"; return void Object.assign(D, was) }
  was.set = await look("admin", { replSetGetStatus: 1 }).catch(e => { if (!(was.fresh = e.code === 94)) throw e; return null });
  if (was.fresh) return void Object.assign(D, was, { conf: null });
  const end = d => may(list("local", { find: "oplog.rs", sort: { $natural: d }, limit: 1, projection: { ts: 1 }, singleBatch: true })), secs = x => new DataView(x[0].ts.bytes.buffer).getUint32(4, true);
  const [conf, first, last, stats] = await Promise.all([may(look("admin", { replSetGetConfig: 1 })), end(1), end(-1), may(look("local", { collStats: "oplog.rs" })), D.sizes ? null : loadSizes()]);
  was.conf = conf?.config;
  if (first?.length && last?.length) was.oplog = { secs: secs(last) - secs(first), from: secs(first) * 1000, stats };
  Object.assign(D, was); // all at once: the page may be drawn while this waits
  for (const m of D.set.members) { const l = LAGS.get(m.name) || [], lag = behind(m); if (lag != null) l.push(lag); if (l.length > LOOKS) l.shift(); LAGS.set(m.name, l) }
}
/** Members and settings as the primary has them now, and a change of them: one version on. */
async function reconfig(change) {
  const c = (await cmd("admin", { replSetGetConfig: 1 })).config;
  change(c);
  c.version = Number(c.version) + 1;
  await cmd("admin", { replSetReconfig: c });
}
const conf = host => D.conf?.members.find(m => m.host === host);
const status = host => D.set?.members.find(m => m.name === host);
const primary = () => D.set?.members.find(m => m.stateStr === "PRIMARY");
/** Only the primary takes changes, and only its dashboard can send them. */
const manages = () => !!(D.conf && primary()?.self);
const up = m => m && (m.self || m.health === 1);
const votes = m => Number(m.votes) > 0;
/** How many voting members may fail while the others still choose a primary. */
const spare = all => Math.max(0, all.filter(m => votes(m) && up(status(m.host))).length - (Math.floor(all.filter(votes).length / 2) + 1));
const reached = m => m.health === 1 || !!m.self;
/** Seconds that a member is behind the primary. null: not known, or nothing to compare. */
const behind = m => {
  const first = primary(), of = x => Number(x.lastAppliedWallTime || x.optimeDate);
  if (!first || m === first || !m.optimeDate || !reached(m) || m.stateStr === "ARBITER") return null;
  return Number(m.optimeDate) >= Number(first.optimeDate) ? 0 : Math.max(0, (of(first) - of(m)) / 1000);
};
/** Waits until another member is primary, and says how long it took. Meanwhile the page shows that it is under way. */
async function handover(from, done) {
  const began = Date.now(); MOVE.from = from; MOVE.at = began;
  try {
    while (Date.now() - began < 30000) {
      await new Promise(r => setTimeout(r, 700));
      if (await may(loadReplication().then(() => true)) && primary() && done(primary())) { say(`${primary().name} is primary now, after ${span(Math.max(1, (Date.now() - began) / 1000))}.`); return }
      if (where() === "replication" && D.shown === "replication" && D.set) put("rs", body());
    }
    say("No other member has taken over yet. This page goes on looking.");
  } finally { MOVE.at = 0; await may(again()) }
}
const MOVE = { at: 0 };
const after = async (text, wait = 800) => { await new Promise(r => setTimeout(r, wait)); await again(); say(text) };

// ---- what a change or a failure would do ----
/** How many of these members may fail while the rest still chooses a primary, when all of them are up. */
const mayLose = all => { const n = all.filter(votes).length; return n - Math.floor(n / 2) - 1 };
const electable = m => Number(m.priority) > 0 && !m.arbiterOnly && votes(m);
/** Who becomes primary when `down` (hosts) have failed: the highest priority first, then who has the newest data. null: nobody can. */
function heir(all, down = new Set()) {
  const here = all.filter(m => !down.has(m.host) && (!status(m.host) || up(status(m.host))));
  if (here.filter(votes).length * 2 <= all.filter(votes).length) return null;
  const now = primary(), lag = m => behind(status(m.host)) ?? 0;
  const can = here.filter(electable).sort((a, b) => Number(b.priority) - Number(a.priority) || (b.host === now?.name) - (a.host === now?.name) || lag(a) - lag(b));
  return can[0]?.host || null;
}
/** What the set is like with these members instead of those it has: for the dialogs that change it. */
function effects(next) {
  const was = D.conf.members, a = mayLose(was), b = mayLose(next), n = next.filter(votes).length, order = next.filter(electable).sort((x, y) => Number(y.priority) - Number(x.priority)), top = order.filter(m => Number(m.priority) === Number(order[0]?.priority)), fails = k => k > 0 ? `Writes go on when ${many(k, "member")} ${k === 1 ? "fails" : "fail"}` : "Writes stop when any voting member fails", first = primary()?.name;
  return checks([
    { kind: b < a ? "bad" : b ? "ok" : "warn", title: fails(b), help: a === b ? "As it is now." : `Now: ${fails(a).replace(/^W/, "w")}.` },
    n % 2 === 0 && { kind: "warn", title: `${many(n, "vote")} ${n === 1 ? "is" : "are"} no safer than ${num(n - 1)}`, help: "An odd number is best: one more member that votes, or one vote less." },
    !order.length ? { kind: "bad", title: "No member could be primary", help: "At least one needs a vote and a priority above 0." } : { kind: "info", title: top.length === 1 ? `${esc(top[0].host)} is preferred as primary` : "No member is preferred as primary", help: top.length === 1 ? order.length > 1 ? `Then ${esc(order[1].host)}.` : "No other can take over." : `Any of ${many(top.length, "member")} with the same priority takes over.` },
    first && top.length === 1 && top[0].host !== first && { kind: "warn", title: "The primary changes", help: "Writes pause for some seconds, and programs connect again." }]);
}
/** A member's settings as lines, to compare. */
const asLines = m => [`host: ${m.host}`, `priority: ${Number(m.priority)}`, `votes: ${Number(m.votes)}`, `hidden: ${!!m.hidden}`, m.arbiterOnly && "arbiterOnly: true", `secondaryDelaySecs: ${Number(m.secondaryDelaySecs || 0)}`, ...Object.entries(m.tags || {}).map(([k, v]) => `tags.${k}: ${v}`)].filter(Boolean).join("\n");

const KINDS = [["full", "Full member", "Has the data, votes, and can become primary."], ["secondary", "Never primary", "Has the data and votes. For a copy in a far place."], ["hidden", "Hidden copy", "Programs don't see it. For backups and reports."], ["delayed", "Delayed copy", "Hidden, and one hour behind. For a look at the time before a mistake."], ["arbiter", "Arbiter", "Only votes, and keeps no data."]];
/** The new member of the dialog, as the set will have it. */
function fresh(f) {
  const kind = f.get("kind"), full = D.conf.members.filter(votes).length >= MOST_VOTERS, m = { _id: Math.max(...D.conf.members.map(m => Number(m._id))) + 1, host: f.get("host").trim(), priority: 1, votes: 1 };
  if (kind !== "full") m.priority = 0;
  if (kind === "hidden" || kind === "delayed") m.hidden = true;
  if (kind === "delayed") Object.assign(m, { secondaryDelaySecs: 3600, votes: 0 });
  if (kind === "arbiter") m.arbiterOnly = true;
  return full && kind !== "arbiter" ? Object.assign(m, { votes: 0, priority: 0 }) : m;
}
function add() {
  const full = D.conf.members.filter(votes).length >= MOST_VOTERS, local = D.conf.members.some(m => /^(localhost|127\.|\[::1\])/.test(m.host));
  const typed = f => { const host = f.get("host").trim(); if (!host) throw Error("Give the address of the new server."); if (!/^(\[[\da-f:.]+\]|[\w.-]+)(:\d{1,5})?$/i.test(host)) throw Error("Give a name or an address, and a port: other-machine:27017."); if (conf(host) || conf(`${host}:27017`)) throw Error(`${host} is in the set already.`) };
  guide("Add member", [
    { name: "Server", title: "Start the new server", help: "With an empty data folder, and the name of this set.", html: `${copy(`kalkidb --replSet ${/^[\w.-]+$/.test(ME.set) ? ME.set : sh(ME.set)}${local ? "" : " --bind_ip 0.0.0.0 --keyFile /etc/kalkidb/set.key"} --port 27017 --dbpath /data`)}${local ? "" : '<p class="help">All members need the same key file. It is how they know each other.</p>'}<label>Its address<input name="host" class="mono" autocomplete="off" autocapitalize="none" spellcheck="false" placeholder="other-machine:27017" required><span class="help">As the other members reach it.${local ? " This set uses addresses of this machine only, so the new one has to as well." : ""}</span></label>`, check: typed },
    { name: "Role", title: "What is it for?", html: `<div class="choices">${KINDS.filter(k => !full || k[0] !== "arbiter").map(([k, t, help]) => choice("kind", k, t, help, k === "full")).join("")}</div>${full ? `<p class="help">The set has ${MOST_VOTERS} voting members, the most there can be, so this one won't vote and can't become primary.</p>` : ""}` },
    { name: "Check", title: "What changes", html: f => { const m = fresh(f), all = D.sizes?.reduce((n, d) => n + Number(d.sizeOnDisk), 0); return `${effects([...D.conf.members, m])}${facts([["New member", `<b class="mono">${esc(m.host)}</b>`], ["Role", KINDS.find(k => k[0] === f.get("kind"))[1]], !m.arbiterOnly && ["Copies first", all ? `About ${size(all)}, from a member that has it` : "All data, from a member that has it"]])}` } },
  ], "Add member", async f => {
    const m = fresh(f);
    try { await reconfig(c => c.members.push(m)) } catch (e) { throw Object.assign(e, { step: 0 }) }
    await after(m.arbiterOnly ? `${m.host} added.` : `${m.host} added. It copies the data now.`);
  });
}
function remove(host) {
  const rest = D.conf.members.filter(m => m.host !== host), stops = !heir(rest);
  sure(`Remove ${esc(host)}?`, `It stops being part of the set and gets no more changes. Its data stays on its disk.${stops ? " <b>The members that are left would not reach a majority, so writes would stop.</b>" : ""}</p>${effects(rest)}<p>`, host, "Remove member", async () => {
    await reconfig(c => c.members = c.members.filter(m => m.host !== host));
    await after(`${host} removed.`);
  });
}
/** The settings of a member, and beside them what the change would do. */
const tagsOf = text => Object.fromEntries(text.split(",").map(t => t.trim()).filter(Boolean).map(t => { const [, k, v] = /^([^:]+):\s*(.+)$/.exec(t) || []; if (!k) throw Error("Write tags as name: value, with commas between them."); return [k.trim(), v.trim()] }));
function edited(m, f) {
  const text = f.get("priority").trim(), priority = Number(text), delay = f.get("delay").trim() || "0";
  if (!text || !(priority >= 0 && priority <= 1000)) throw Error("Give a priority from 0 to 1000.");
  if (!/^\d{1,8}$/.test(delay)) throw Error("Give the delay in whole minutes.");
  const now = { ...m, priority, votes: f.has("votes") ? 1 : 0, hidden: f.has("hidden"), tags: tagsOf(f.get("tags")), secondaryDelaySecs: +delay === Math.round(Number(m.secondaryDelaySecs || 0) / 60) ? Number(m.secondaryDelaySecs || 0) : +delay * 60 };
  if (priority && !now.votes) throw Error("A member that doesn't vote needs priority 0.");
  if (priority && now.hidden) throw Error("A hidden member needs priority 0.");
  if (priority && now.secondaryDelaySecs) throw Error("A member that stays behind needs priority 0.");
  return now;
}
function settings(host) {
  const m = conf(host), tags = Object.entries(m.tags || {}).map(([k, v]) => `${k}: ${v}`).join(", ");
  ask(`Settings of ${esc(host)}`, `<div class="y-form"><div class="fields"><label>Priority<input name="priority" inputmode="decimal" autocomplete="off" value="${Number(m.priority)}"><span class="help">0 to 1000. The highest one is preferred as primary. 0 never becomes primary.</span></label>
${toggle("votes", votes(m), "Votes in elections")}${toggle("hidden", !!m.hidden, "Hidden from programs", "For backups and reports.")}
<label>Stays behind by, in minutes<input name="delay" inputmode="numeric" autocomplete="off" value="${Math.round(Number(m.secondaryDelaySecs || 0) / 60)}"><span class="help">0 follows at once. A copy of an hour ago helps after a mistake.</span></label>
<label>Tags<input name="tags" autocomplete="off" autocapitalize="none" spellcheck="false" value="${esc(tags)}" placeholder="region: eu, disk: ssd"><span class="help">Programs can ask for members with certain tags.</span></label></div><div class="y-effects" id="rs-effects" role="status"></div></div>`, "Save", async f => {
    const now = edited(m, f);
    await reconfig(c => { const x = c.members.find(x => x.host === host); Object.assign(x, { priority: now.priority, votes: now.votes, hidden: now.hidden, tags: now.tags, secondaryDelaySecs: now.secondaryDelaySecs }) });
    await after("Saved.");
  }, "main", { shape: "wide y-short" });
  const show = () => { let html; try { const now = edited(m, new FormData($("form", dlg))); html = `<h3>What changes</h3>${effects(D.conf.members.map(x => x === m ? now : x))}${textDiff(asLines(m), asLines(now), { title: esc(host), same: "You haven't changed anything yet." })}` } catch (e) { html = `<h3>What changes</h3>${alert(esc(e.message), "warn")}` } $("#rs-effects").innerHTML = html };
  $("form", dlg).addEventListener("input", show); show();
}
/** The member gets the highest priority, and takes over by itself. */
function prefer(host) {
  const others = D.conf.members.filter(m => m.host !== host), top = Math.max(0, ...others.map(m => Number(m.priority)));
  ask(`Make ${esc(host)} primary?`, `<p>It gets a higher priority than the others, and takes over in about ${span(Number(D.conf.settings.electionTimeoutMillis) / 1000)}. Writes pause for a moment, and programs connect again.</p><p class="help">It stays the preferred primary until you change the priorities.</p>`, "Make primary", async () => {
    if (top >= 1000) throw Error("Another member has priority 1000, the highest there is. Lower it first in its settings.");
    await reconfig(c => { const m = c.members.find(x => x.host === host); if (!(Number(m.priority) > top)) m.priority = top + 1 });
    handover(primary().name, p => p.name === host);
  });
}
function stepdown() {
  const me = conf(primary().name), back = D.conf.members.some(m => m.host !== me.host && Number(m.priority) > 0 && Number(m.priority) < Number(me.priority));
  ask("Hand over the primary?", `<p>This server stops being primary, and another member that has all the data takes over. Writes pause for some seconds, and programs connect again.</p><p class="help">It can't be primary again for one minute.${back ? " It has a higher priority than others, so it may take over again after that." : ""}</p>`, "Hand over", async () => {
    const from = primary().name;
    await cmd("admin", { replSetStepDown: 60 });
    handover(from, p => p.name !== from);
  });
}
function stepup() {
  ask("Make this member primary?", "<p>This server asks the others to choose it now. Writes pause for some seconds, and programs connect again.</p><p class=\"help\">A member with a higher priority takes over again after a while.</p>", "Make primary", async () => {
    await cmd("admin", { replSetStepUp: 1 });
    handover("", p => p.self);
  });
}
async function begin() {
  const argv = (await may(look("admin", { getCmdLineOpts: 1 })))?.argv || [], keeps = argv.includes("--configsvr");
  ask("Begin the set", `<p>This server becomes the first member of <b>${esc(ME.set)}</b>. Its data stays.</p><label>Address of this server<input name="host" class="mono" autocomplete="off" autocapitalize="none" spellcheck="false" value="${esc(`${location.hostname}:${ME.port}`)}" required><span class="help">As other members will reach it. "localhost" only works if all of them run on this machine.</span></label>`, "Begin set", async f => {
    await cmd("admin", { replSetInitiate: { _id: ME.set, ...keeps && { configsvr: true }, members: [{ _id: 0, host: f.get("host").trim() }] } });
    await after("The set has begun.", 1500);
  });
}
// ---- the page ----
const ROLES = { PRIMARY: "Primary", SECONDARY: "Secondary", ARBITER: "Arbiter", RECOVERING: "Recovering", STARTUP: "Starting", STARTUP2: "Copying the data", ROLLBACK: "Undoing writes", REMOVED: "Removed", DOWN: "Away", UNKNOWN: "Not known" };
const roleOf = m => reached(m) ? ROLES[m.stateStr] || esc(m.stateStr) : "Away";
/** The state of a member. Its role stands elsewhere, so that a healthy one needs one word. */
const health = m => !reached(m) ? state("bad", "Can't be reached") : /^(PRIMARY|SECONDARY|ARBITER)$/.test(m.stateStr) ? (behind(m) || 0) > 10 ? state("warn", "Behind") : state("ok", "Healthy") : state("info", roleOf(m));
const lagText = s => s == null ? "–" : s < 1 ? s ? `${num(s * 1000)} ms` : "0 s" : s < 60 ? `${num(s, s < 10 ? 1 : 0)} s` : span(s);
/** The last looks at a member's lag as a line. Its height is one second at least, so that nothing looks like much. */
function lagLine(m) {
  const l = LAGS.get(m.name) || [], most = Math.max(1, ...l), at = (v, i) => `${(100 * (LOOKS - l.length + i) / (LOOKS - 1)).toFixed(1)} ${(22 - 20 * v / most).toFixed(1)}`;
  return `<svg class="y-lagline ${(l.at(-1) || 0) > 10 ? "late" : ""}" viewBox="0 0 100 24" preserveAspectRatio="none" aria-hidden="true">${l.length < 2 ? "" : `<path d="M${l.map(at).join("L")}"/>`}</svg>`;
}
const marks = m => { const c = conf(m.name); return [m.self && badge("You are here", "info"), c?.hidden && badge("Hidden"), c && !votes(c) && badge("No vote"), c && !c.arbiterOnly && !Number(c.priority) && badge("Never primary")].filter(Boolean).join(" ") };
function actions(m) {
  const c = conf(m.name);
  if (!manages() || !c) return [];
  const can = !m.self && up(m) && m.stateStr === "SECONDARY" && !c.arbiterOnly && !c.hidden && votes(c) && Number(c.priority) > 0;
  return [can && { text: "Make primary", act: "rsprefer", arg: m.name, sign: "up" }, m.self && D.conf.members.length > 1 && { text: "Hand over the primary", act: "rsstepdown", sign: "refresh" },
    !c.arbiterOnly && { text: "Settings", act: "rssettings", arg: m.name, sign: "settings" }, !m.self && { text: "Remove from set", act: "rsremove", arg: m.name, sign: "trash", danger: true }].filter(Boolean);
}
const menu = m => { const all = actions(m); return all.length ? menuBtn(all, { name: `Actions for ${esc(m.name)}` }) : "" };
const named = m => `${btn("rsmember", esc(m.name), "link y-open", m.name)}`;
function first_(m) {
  return `<article class="y-node y-first"><header><span class="y-role">${sign("databases")}Primary</span>${menu(m)}</header>${named(m)}<div class="row">${health(m)}${marks(m)}</div>
${facts([["Takes", "All writes"], m.uptime && ["Running for", span(Number(m.uptime))], m.electionDate && ["Primary for", span((Date.now() - m.electionDate) / 1000)]])}</article>`;
}
function follower(m) {
  const lag = behind(m), full = reached(m) && m.stateStr !== "ARBITER";
  return `<article class="y-node ${reached(m) ? "" : "ill"}"><div class="y-who">${named(m)}<div class="row"><span class="y-role">${roleOf(m)}</span>${marks(m)}</div></div>
<div class="y-lag">${full ? `<span class="help">Lag</span><b class="${(lag || 0) > 10 ? "late" : ""}">${lagText(lag)}</b>${lagLine(m)}` : `<span class="help">${m.stateStr === "ARBITER" ? "Votes only" : "Last heard"}</span><b>${m.stateStr === "ARBITER" && reached(m) ? "–" : m.lastHeartbeatRecv > 0 ? since(m.lastHeartbeatRecv) : "Never"}</b>`}</div><div class="y-health">${health(m)}</div>${menu(m)}</article>`;
}
/** How the set is as a whole: kind, title, what it means. */
function verdict() {
  const all = D.set.members, first = primary(), away = all.filter(m => !reached(m)).length, can = canLose();
  if (MOVE.at) return ["info", "The primary is changing", `For ${span(Math.max(1, (Date.now() - MOVE.at) / 1000))}. Writes wait until another member has taken over.`];
  if (!first) return ["bad", "Nothing can be written", "There is no primary. More than half of the votes have to reach each other to choose one."];
  if (all.length === 1) return ["info", "The set has one member", "Nothing takes over when it fails. Add two more, and one of three may fail."];
  const still = can ? `Writes go on if ${can === 1 ? "one more member fails" : `${num(can)} more members fail`}.` : "If one more member fails, writes stop.";
  if (away) return ["warn", `${many(away, "member")} can't be reached`, still];
  const late = all.filter(m => (behind(m) || 0) > 10).length;
  return late ? ["warn", `${many(late, "member")} ${late === 1 ? "is" : "are"} behind`, still] : [can ? "ok" : "warn", can ? "All members are healthy" : "No member may fail", can ? still.replace("one more member", "one member").replace(" more members", " members") : still];
}
const canLose = () => D.conf ? spare(D.conf.members) : Math.max(0, D.set.members.filter(reached).length - Number(D.set.majorityVoteCount));
/** One mark for each vote, and how many of them it takes. */
function quorum() {
  if (!D.conf) return "";
  const all = D.conf.members.filter(votes), here = all.filter(m => up(status(m.host))).length, need = Math.floor(all.length / 2) + 1;
  return `<div class="y-quorum"><span class="y-votes" aria-hidden="true">${all.map((_, i) => `<i class="${i < here ? "on" : ""} ${i === need - 1 ? "need" : ""}"></i>`).join("")}</span><span><b>${num(here)} of ${many(all.length, "vote")}</b><span class="help">${num(need)} needed to write</span></span></div>`;
}
function body() {
  const r = D.set, first = primary(), others = r.members.filter(m => m !== first), [kind, title, text] = verdict(), o = D.oplog, used = o?.stats?.maxSize ? 100 * Number(o.stats.size) / Number(o.stats.maxSize) : null, c = D.conf?.settings;
  return `<section class="y-set"><div class="y-verdict is-${kind}"><span class="y-sign">${icon(kind)}</span><div><h2>${title}</h2><p class="help">${text}</p></div>${quorum()}</div>
<div class="y-tree ${first ? "" : "loose"} ${others.length ? "" : "alone"}">${first ? first_(first) : ""}${others.length ? `<div class="y-rest">${others.map(follower).join("")}</div>` : ""}</div>${note()}</section>${trial()}
<div class="two">${o ? card("Oplog", `<p class="y-amount"><b>${o.secs < 60 ? "Just begun" : span(o.secs)}</b> ${o.secs < 60 ? "" : "of changes"}</p>${used == null ? "" : meter(used)}<p class="help">${o.stats ? `${size(o.stats.size)}${o.stats.maxSize ? ` of ${size(o.stats.maxSize)}` : ""}. ` : ""}A member that is away for longer than the oplog goes back has to copy everything again.</p>`) : ""}
${card("Elections", facts([first?.electionDate && ["Last election", `${since(first.electionDate)}, won by <b>${esc(first.name)}</b>`], ["Term", num(r.term)], c && ["Called after", `${span(Number(c.electionTimeoutMillis) / 1000)} without a primary`], c && ["Members ask each other", `Every ${span(Number(c.heartbeatIntervalMillis) / 1000)}`], ["A majority write waits for", many(r.writeMajorityCount ?? r.majorityVoteCount, "member")]]))}</div>`;
}
/** Members that the person has failing in the trial, which changes nothing in the set. */
const FAIL = new Set();
function trial() {
  const all = D.conf?.members || [], n = all.filter(votes).length;
  if (all.length < 2) return "";
  for (const h of FAIL) if (!conf(h)) FAIL.delete(h);
  const down = m => FAIL.has(m.host), gone = m => !up(status(m.host)), left = all.filter(m => votes(m) && !down(m) && !gone(m)).length, need = Math.floor(n / 2) + 1, next = heir(all, FAIL), first = primary()?.name;
  const [kind, title, text] = !FAIL.size ? ["info", "Nothing fails", "Select the members that should fail."] : next ? ["ok", next === first ? "Writes go on without a pause" : "Writes go on after a short pause", next === first ? `${esc(next)} stays primary, with ${num(left)} of ${many(n, "vote")}.` : `${esc(next)} takes over in about ${span(Number(D.conf.settings?.electionTimeoutMillis || 10000) / 1000)}, with ${num(left)} of ${many(n, "vote")}.`]
    : ["bad", "Writes stop", left < need ? `${num(left)} of ${many(n, "vote")} ${left === 1 ? "is" : "are"} left, and ${num(need)} are needed. Reading goes on where programs allow it. ${need - left === 1 ? "One of them has" : `${num(need - left)} of them have`} to come back.` : "No member that is left may be primary."];
  return card("Try out a failure", `<div class="y-trial"><div class="y-fails" role="group" aria-label="Members that fail">${all.map(m => `<button type="button" data-act="rsfail" data-arg="${esc(m.host)}" aria-pressed="${down(m)}" ${gone(m) ? "disabled" : ""}><span class="y-box" aria-hidden="true">${down(m) ? sign("close") : ""}</span><span><b>${esc(m.host)}</b><span class="help">${gone(m) ? "Away already" : down(m) ? "Fails" : m.host === first ? "Primary" : m.arbiterOnly ? "Arbiter" : "Secondary"}${votes(m) ? "" : ", no vote"}</span></span></button>`).join("")}</div>
<div class="y-outcome is-${kind}" role="status"><span class="y-sign">${icon(kind)}</span><div><h3>${title}</h3><p class="help">${text}</p></div></div></div>`, { help: "This only shows what would happen. Nothing in the set changes.", right: FAIL.size ? btn("rsfailnone", "Start over", "small") : "" });
}
Object.assign(ACT, { rsfail: h => { if (!FAIL.delete(h)) FAIL.add(h); put("rs", body()) }, rsfailnone: () => { FAIL.clear(); put("rs", body()) } });
/** For a member that isn't the primary: where changes are made. */
function note() {
  const first = primary(), me = D.set.members.find(m => m.self);
  if (first?.self) return "";
  const able = me?.stateStr === "SECONDARY" && Number(conf(me.name)?.priority) > 0;
  return `<div class="foot"><span>${first ? `To change the set, open the dashboard of the primary, <b>${esc(first.name)}</b>.` : "Members can be changed once there is a primary."}</span>${able ? btn("rsstepup", "Make this member primary", "small") : ""}</div>`;
}
const ABOUT_SETS = "The same data on several servers, so that one can fail.";
function page() {
  if (!ME.set && D.router) return head("Replication", ABOUT_SETS) + empty("replication", "This server is a router", 'It keeps no data. Each shard is a replica set of its own, managed in its own dashboard. The shards are on the page <a href="#sharding">Sharding</a>.');
  if (!ME.set) return head("Replication", ABOUT_SETS) + blank("replication", "This server stands alone", "In a replica set, another member takes over when one fails. Transactions, change streams and continuous backup need a set too, if only of one member.", "", [["Start the server with a name for the set", "Add this to the options that it is started with now.", "--replSet rs0"], ["Begin the set", "Open this page again, and choose Begin the set. The data stays.", ""], ["Add the others", "Start each with the same name, and add it here. It gets the data from this one.", ""]]);
  const name = `Replica set <b>${esc(ME.set)}</b>`, again_ = btn("reload", "Refresh");
  if (!D.set) return head("Replication", name, again_) + (D.fresh ? empty("replication", "The set has not begun", `This server knows the name ${esc(ME.set)}, but not yet its members. Begin the set here on one server, then add the others.`, btn("rsbegin", "Begin the set", "main")) : "");
  return head("Replication", `${name} · ${many(D.set.members.length, "member")}`, again_ + (manages() ? btn("rsadd", sign("plus") + "Add member", "main") : "")) + `<div id="rs" class="y-stack">${body()}</div>`;
}
/** One member, with all that is known of it. */
function openMember(name, from) {
  const m = status(name), c = conf(name), able = actions(m);
  if (!m) return;
  const lag = behind(m);
  openSide(esc(name), `<div class="row">${health(m)}<span class="y-role">${roleOf(m)}</span>${marks(m)}</div>${m.infoMessage ? alert(esc(m.infoMessage), "info") : ""}${m.lastHeartbeatMessage && !reached(m) ? alert(esc(m.lastHeartbeatMessage)) : ""}
<section><h3>Copying</h3>${facts([lag != null && ["Lag", lagText(lag)], m.syncSourceHost && ["Copies from", `<span class="mono">${esc(m.syncSourceHost)}</span>`], m.optimeDate && Number(m.optimeDate) > 0 && ["Has everything up to", `${day(m.optimeDate)}, ${m.optimeDate.toLocaleTimeString("en-GB")}`]])}</section>
<section><h3>Connection</h3>${facts([m.uptime && reached(m) && ["Running for", span(Number(m.uptime))], !m.self && ["Last heard", m.lastHeartbeatRecv > 0 ? since(m.lastHeartbeatRecv) : "Never"], m.pingMs != null && ["Distance", `${num(m.pingMs)} ms`], m.self && ["This", "The server whose dashboard you have open"]])}</section>
${c ? `<section><h3>Role in the set</h3>${facts([["Priority", Number(c.priority) ? num(c.priority, Number(c.priority) % 1 ? 1 : 0) : "0, never primary"], ["Votes", votes(c) ? "Yes" : "No"], ["Seen by programs", c.hidden ? "No, hidden" : "Yes"], Number(c.secondaryDelaySecs) > 0 && ["Stays behind by", span(Number(c.secondaryDelaySecs))], Object.keys(c.tags || {}).length && ["Tags", Object.entries(c.tags).map(([k, v]) => `<span class="tag">${esc(k)}: ${esc(v)}</span>`).join(" ")]])}</section>` : ""}
${able.length ? `<div class="end">${able.toReversed().map(a => btn(a.act, a.text, a.danger ? "danger" : "", a.arg || "")).join("")}</div>` : ""}`, from);
}
Object.assign(ACT, { rsadd: add, rsremove: remove, rssettings: settings, rsprefer: prefer, rsstepdown: stepdown, rsstepup: stepup, rsbegin: begin, rsmember: openMember });

/** What the head shows: the page is drawn as a whole when that changes, and otherwise only what is under it. */
const shape = () => JSON.stringify([D.fresh, D.set?.members.length, manages()]);
let drawn = "";
V.replication = {
  load: async () => { await loadReplication(); drawn = shape() },
  html: page,
  // a new member copies, and a handover takes a moment: the page follows by itself
  tick: n => n % 3 || !ME.set ? [] : [loadReplication()],
  show: () => { if (dlg.open || !side.hidden || pop.matches(":popover-open")) return; if (shape() !== drawn) { drawn = shape(); draw() } else if (D.set) put("rs", body()) },
};
})();
