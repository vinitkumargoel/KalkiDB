"use strict";
// What changes a replica set, on the page Replication (access.js): begin it, add and remove members, choose the primary. Every change
// goes to the primary as replSetReconfig, replSetStepDown or replSetStepUp, and asks first where it can interrupt writes.

/** What access.js puts on its page. */
const REPL = (() => {
const MOST_VOTERS = 7;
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
const after = async (text, wait = 800) => { await new Promise(r => setTimeout(r, wait)); await again(); say(text) };

const KINDS = [["full", "Full member", "Has the data, votes, and can become primary."], ["secondary", "Never primary", "Has the data and votes. For a copy in a far place."], ["hidden", "Hidden copy", "Programs don't see it. For backups and reports."], ["arbiter", "Arbiter", "Only votes, and keeps no data."]];
function add() {
  const full = D.conf.members.filter(votes).length >= MOST_VOTERS;
  ask("Add member", `<p>Start the new server first with <code>--replSet ${esc(ME.set)}</code> and an empty data folder.</p><label>Address<input name="host" class="mono" autocomplete="off" autocapitalize="none" spellcheck="false" placeholder="other-machine:27017" required><span class="help">As the other members reach it. ${D.conf.members.some(m => /^(localhost|127\.|\[::1\])/.test(m.host)) ? "This set uses addresses of this machine only, so the new one has to as well." : ""}</span></label><div class="choices">${KINDS.map(([k, t, help]) => choice("kind", k, t, help, k === "full")).join("")}</div>${full ? `<p class="help">The set has ${MOST_VOTERS} voting members, the most there can be, so this one won't vote and can't become primary.</p>` : ""}`, "Add member", async f => {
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
  });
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

/** What the page shows, without the numbers that change by the second: it is drawn anew when this does. */
const shape = () => JSON.stringify([D.set?.members.map(m => [m.name, m.stateStr, m.health]), Number(D.conf?.version), D.fresh]);
let drawn = "";
Object.assign(V.replication, {
  // a new member copies, and a handover takes a moment: the page follows by itself
  tick: n => n % 3 || !ME.set ? [] : [V.replication.load()],
  show: () => { if (shape() !== drawn && !dlg.open && side.hidden && !pop.matches(":popover-open")) draw(); drawn = shape() },
});

return {
  /** The buttons beside the title. */
  tools: () => manages() ? btn("rsadd", sign("plus") + "Add member", "main") : "",
  /** The menu of one member's card. */
  menu(m) {
    if (!manages()) return "";
    const c = conf(m.name);
    if (!c) return "";
    const can = !m.self && up(m) && m.stateStr === "SECONDARY" && !c.arbiterOnly && !c.hidden && votes(c) && Number(c.priority) > 0;
    const items = [can && { text: "Make primary", act: "rsprefer", arg: m.name, sign: "up" }, m.self && D.conf.members.length > 1 && { text: "Hand over the primary", act: "rsstepdown", sign: "refresh" },
      !c.arbiterOnly && { text: "Settings", act: "rssettings", arg: m.name, sign: "settings" }, !m.self && { text: "Remove from set", act: "rsremove", arg: m.name, sign: "trash", danger: true }];
    return items.some(Boolean) ? menuBtn(items, { name: `Actions for ${esc(m.name)}` }) : "";
  },
  /** For a member that isn't the primary: where changes are made. */
  note() {
    const first = primary(), me = D.set?.members.find(m => m.self);
    if (!D.set || first?.self) return "";
    const able = me?.stateStr === "SECONDARY" && Number(conf(me.name)?.priority) > 0;
    return `<div class="row"><span class="help">${first ? `To add or remove members, open the dashboard of the primary, ${esc(first.name)}.` : "Members can be changed once there is a primary."}</span>${able ? btn("rsstepup", "Make this member primary", "small") : ""}</div>`;
  },
  begin: () => btn("rsbegin", "Begin the set", "main"),
};
})();
