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
  const [conf, first, last, stats] = await Promise.all([may(look("admin", { replSetGetConfig: 1 })), end(1), end(-1), may(look("local", { collStats: "oplog.rs" }))]);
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
const after = async (text, wait = 800) => { await new Promise(r => setTimeout(r, wait)); await again(); say(text) };

const KINDS = [["full", "Full member", "Has the data, votes, and can become primary."], ["secondary", "Never primary", "Has the data and votes. For a copy in a far place."], ["hidden", "Hidden copy", "Programs don't see it. For backups and reports."], ["arbiter", "Arbiter", "Only votes, and keeps no data."]];
function add() {
  const full = D.conf.members.filter(votes).length >= MOST_VOTERS;
  const local = D.conf.members.some(m => /^(localhost|127\.|\[::1\])/.test(m.host));
  ask("Add member", `<ol class="y-steps"><li><div><h3>Start the new server</h3><p class="help">With an empty data folder, and the name of this set.</p>${copy(`kalkidb --replSet ${quoted(ME.set)} --port 27017 --dbpath /data`)}</div></li>
<li><div><h3>Give its address</h3><label><span class="hidden">Address</span><input name="host" class="mono" autocomplete="off" autocapitalize="none" spellcheck="false" placeholder="other-machine:27017" required><span class="help">As the other members reach it.${local ? " This set uses addresses of this machine only, so the new one has to as well." : ""}</span></label></div></li>
<li><div><h3>Choose what it is for</h3><div class="choices">${KINDS.map(([k, t, help]) => choice("kind", k, t, help, k === "full")).join("")}</div>${full ? `<p class="help">The set has ${MOST_VOTERS} voting members, the most there can be, so this one won't vote and can't become primary.</p>` : ""}</div></li></ol>`, "Add member", async f => {
    const host = f.get("host").trim(), kind = f.get("kind");
    if (!host) throw Error("Give the address of the new server.");
    await reconfig(c => {
      const m = { _id: Math.max(...c.members.map(m => Number(m._id))) + 1, host };
      if (kind === "secondary" || kind === "hidden") m.priority = 0;
      if (kind === "hidden") m.hidden = true;
      if (kind === "arbiter") m.arbiterOnly = true;
      else if (full) Object.assign(m, { votes: 0, priority: 0 });
      c.members.push(m);
    });
    await after(`${host} added. It copies the data now.`);
  }, "main", { shape: "sheet" });
}
function remove(host) {
  const rest = D.conf.members.filter(m => m.host !== host), can = spare(rest), left = rest.filter(votes).length, here = rest.filter(m => votes(m) && up(status(m.host))).length;
  const after_ = here <= left / 2 ? "<b>The members that are left would not reach a majority, so writes would stop.</b>" : can ? `The set will then still take writes when ${many(can, "member")} fails.` : "The set will then stop taking writes when one more member fails.";
  sure(`Remove ${esc(host)}?`, `It stops being part of the set and gets no more changes. Its data stays on its disk. ${after_}`, host, "Remove member", async () => {
    await reconfig(c => c.members = c.members.filter(m => m.host !== host));
    await after(`${host} removed.`);
  });
}
function settings(host) {
  const m = conf(host), self = status(host)?.self;
  ask(`Settings of ${esc(host)}`, `<label>Priority<input name="priority" inputmode="decimal" autocomplete="off" value="${Number(m.priority)}"><span class="help">0 to 1000. The highest one is preferred as primary. 0 never becomes primary.</span></label>
${toggle("votes", votes(m), "Votes in elections", "A member that doesn't vote needs priority 0.")}${toggle("hidden", !!m.hidden, "Hidden from programs", "A hidden member needs priority 0.")}
<p class="help">${self ? "If the change keeps this member from being primary, it hands over, and writes pause for some seconds." : "A member with a higher priority than the primary takes over after some seconds, and writes pause meanwhile."}</p>`, "Save", async f => {
    const text = f.get("priority").trim(), priority = Number(text);
    if (!text || !(priority >= 0 && priority <= 1000)) throw Error("Give a priority from 0 to 1000.");
    await reconfig(c => Object.assign(c.members.find(x => x.host === host), { priority, votes: f.has("votes") ? 1 : 0, hidden: f.has("hidden") }));
    await after("Saved.");
  });
}
/** The member gets the highest priority, and takes over by itself. */
function prefer(host) {
  const others = D.conf.members.filter(m => m.host !== host), top = Math.max(0, ...others.map(m => Number(m.priority)));
  ask(`Make ${esc(host)} primary?`, `<p>It gets a higher priority than the others, and takes over in about ${span(Number(D.conf.settings.electionTimeoutMillis) / 1000)}. Writes pause for a moment, and programs connect again.</p><p class="help">It stays the preferred primary until you change the priorities.</p>`, "Make primary", async () => {
    if (top >= 1000) throw Error("Another member has priority 1000, the highest there is. Lower it first in its settings.");
    await reconfig(c => { const m = c.members.find(x => x.host === host); if (!(Number(m.priority) > top)) m.priority = top + 1 });
    await after(`${host} takes over shortly. Refresh to see it.`);
  });
}
function stepdown() {
  const me = conf(primary().name), back = D.conf.members.some(m => m.host !== me.host && Number(m.priority) > 0 && Number(m.priority) < Number(me.priority));
  ask("Hand over the primary?", `<p>This server stops being primary, and another member that has all the data takes over. Writes pause for some seconds, and programs connect again.</p><p class="help">It can't be primary again for one minute.${back ? " It has a higher priority than others, so it may take over again after that." : ""}</p>`, "Hand over", async () => {
    await cmd("admin", { replSetStepDown: 60 });
    await after("Handed over.", 1500);
  });
}
function stepup() {
  ask("Make this member primary?", "<p>This server asks the others to choose it now. Writes pause for some seconds, and programs connect again.</p><p class=\"help\">A member with a higher priority takes over again after a while.</p>", "Make primary", async () => {
    await cmd("admin", { replSetStepUp: 1 });
    await after("This member is primary now.", 1500);
  });
}
async function begin() {
  const argv = (await may(look("admin", { getCmdLineOpts: 1 })))?.argv || [], keeps = argv.includes("--configsvr");
  ask("Begin the set", `<p>This server becomes the first member of <b>${esc(ME.set)}</b>. Its data stays.</p><label>Address of this server<input name="host" class="mono" autocomplete="off" autocapitalize="none" spellcheck="false" value="${esc(`${location.hostname}:${ME.port}`)}" required><span class="help">As other members will reach it. "localhost" only works if all of them run on this machine.</span></label>`, "Begin set", async f => {
    await cmd("admin", { replSetInitiate: { _id: ME.set, ...keeps && { configsvr: true }, members: [{ _id: 0, host: f.get("host").trim() }] } });
    await after("The set has begun.", 1500);
  });
}
Object.assign(ACT, { rsadd: add, rsremove: remove, rssettings: settings, rsprefer: prefer, rsstepdown: stepdown, rsstepup: stepup, rsbegin: begin });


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
<div class="y-tree ${first ? "" : "loose"} ${others.length ? "" : "alone"}">${first ? first_(first) : ""}${others.length ? `<div class="y-rest">${others.map(follower).join("")}</div>` : ""}</div>${note()}</section>
<div class="two">${o ? card("Oplog", `<p class="y-amount"><b>${o.secs < 60 ? "Just begun" : span(o.secs)}</b> ${o.secs < 60 ? "" : "of changes"}</p>${used == null ? "" : meter(used)}<p class="help">${o.stats ? `${size(o.stats.size)}${o.stats.maxSize ? ` of ${size(o.stats.maxSize)}` : ""}. ` : ""}A member that is away for longer than the oplog goes back has to copy everything again.</p>`) : ""}
${card("Elections", facts([first?.electionDate && ["Last election", `${since(first.electionDate)}, won by <b>${esc(first.name)}</b>`], ["Term", num(r.term)], c && ["Called after", `${span(Number(c.electionTimeoutMillis) / 1000)} without a primary`], c && ["Members ask each other", `Every ${span(Number(c.heartbeatIntervalMillis) / 1000)}`], ["A majority write waits for", many(r.writeMajorityCount ?? r.majorityVoteCount, "member")]]))}</div>`;
}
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
