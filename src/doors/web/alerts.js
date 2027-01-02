"use strict";
// The page Alerts: who is told when something is wrong, what is looked at, and what has happened. The command manageAlerts has it all
// (src/doors/alerts). Its names begin with al.

/** `d`: what manageAlerts "get" says. */
const AL = { d: null, now: {} };
const AL_KINDS = { email: ["Email", "file", "Through a mail server of yours"], slack: ["Slack", "link", "To a channel, with an incoming webhook. Mattermost takes these too"], webhook: ["Webhook", "arrow", "A signed message to an address of yours"] };
/** What can be looked at: its name, what it means, and its number if it has one: what it counts, the least and the most. */
const AL_RULES = {
  disk: ["The disk is filling up", "The disk with the data is this full or more.", "% full", 1, 100],
  backup: ["The backup fails or is behind", "With --backupTo: the backup can't write, or is further behind than this.", "minutes behind", 1, 10080],
  member: ["A member is down", "A member of the replica set can't be reached, or there is no primary, for this long.", "minutes", 0, 1440],
  connections: ["Connections are near the limit", "This share of the allowed connections is open.", "% of the limit", 1, 100],
  files: ["Stored files are damaged", "A piece of a file in a bucket does not match its checksum."],
  certificate: ["The certificate is ending", "With encryption on: the server's certificate ends within this time.", "days left", 1, 365],
};
const alAsk = (what, more = {}) => cmd("admin", { manageAlerts: what, ...more });
const alLoad = async () => AL.d = await look("admin", { manageAlerts: "get" });
/** What each check would see now, in the numbers that the server looks at itself (src/doors/alerts/checks.rs). What the user may not see stays away. */
async function alLook() {
  const [s, files, set] = await Promise.all([may(look("admin", { serverStatus: 1, none: true, connections: 1, security: 1, kalkidb: 1 })), may(look("admin", { filesStatus: 1 })), ME.set ? may(look("admin", { replSetGetStatus: 1 })) : null]);
  const now = AL.now = {}, c = s?.connections, b = s?.kalkidb?.backup, disk = files?.disk, till = s?.security?.SSLServerCertificateExpirationDate;
  if (Number(disk?.total)) now.disk = { n: Math.floor(100 * (Number(disk.total) - Number(disk.free)) / Number(disk.total)), text: `${size(disk.free)} free` };
  if (s) now.backup = !b ? { none: "No backup is set up" } : b.state === "failing" ? { bad: "It is failing" } : { n: Math.floor(Number(b.secondsBehind || 0) / 60), text: "behind" };
  if (c) { const open = Number(c.current), most = open + Number(c.available); now.connections = { n: 100 * open / most, text: `${num(open)} of ${num(most)}` } }
  const all = set?.members, up = all?.filter(m => m.self || Number(m.health)).length;
  if (!ME.set) now.member = { none: "Not a replica set" }; else if (all) now.member = up < all.length ? { bad: `${num(all.length - up)} of ${num(all.length)} down` } : { well: `All ${num(up)} are up` };
  if (files) now.files = Number(files.damaged) ? { bad: many(files.damaged, "damaged piece") } : { well: "None damaged" };
  if (!ME.tls) now.certificate = { none: "Encryption is off" }; else if (till) now.certificate = { n: Math.floor((till - Date.now()) / 864e5), text: "left", least: true };
}
/** A check's number now beside its limit, on one line. `limit`: what stands in its field, saved or not. */
function alSeen(k, limit, on) {
  const s = AL.now[k];
  if (!s) return '<span class="help">Not known</span>';
  if (s.none) return `<span class="help">${s.none}</span>`;
  if (s.bad || s.well) return s.bad ? state("warn", s.bad) : state("ok", s.well);
  const bad = s.least ? s.n < limit : k === "backup" ? s.n > limit : s.n >= limit, most = k === "backup" ? Math.max(2 * limit, s.n, 1) : k === "certificate" ? Math.max(3 * limit, Math.min(s.n, 365)) : 100, unit = k === "backup" ? " min" : k === "certificate" ? " days" : "%";
  return `<span class="al-amount"><b>${s.n > 0 && s.n < 1 ? "under 1" : num(s.n)}${unit}</b> <span class="help">${s.text}</span></span><span class="al-line ${bad ? "al-over" : ""}" aria-hidden="true">${bar(100 * s.n / most)}<i data-width="${Math.min(100, 100 * limit / most)}"></i></span>${bad && on ? '<span class="al-would">Over the limit</span>' : ""}`;
}
/** The checks as they stand in the form now: a limit shows what it would do before it is saved. */
function alSee() {
  const f = $("[data-form=alrules]");
  for (const k in AL_RULES) put("al-see-" + k, alSeen(k, Number(f ? f.elements["value_" + k]?.value : AL.d.rules[k].value), f ? f.elements["on_" + k].checked : AL.d.rules[k].on));
}

const alNow = () => AL.d.active.map(a => alert(`<b>${esc(a.title)}.</b> ${esc(plain(a.message))} <span class="help">Since ${since(a.since)}.</span>`, "warn")).join("");
/** How it stands, in four numbers. */
function alNumbers() {
  const d = AL.d, bad = d.active.length, on = Object.keys(AL_RULES).filter(k => d.rules[k].on).length, all = d.channels, used = all.filter(c => c.on), lost = used.filter(c => d.sends[c.id]?.error).length, last = d.history[0];
  return `<div class="tiles strip">${tile("Now", !used.length ? "Not watching" : bad ? `${num(bad)} wrong` : "All well", !used.length ? "no channel is on" : bad ? esc(d.active[0].title) : "checked every half minute", `<i class="al-light ${!used.length ? "" : bad ? "al-wrong" : "al-well"}"></i>`)}${tile("Checks", `${num(on)} <small>of ${num(Object.keys(AL_RULES).length)}</small>`, on ? "are on" : "all are off")}${tile("Channels", num(used.length), lost ? `<span class="al-lost">${num(lost)} can't be reached</span>` : used.length < all.length ? `${num(all.length - used.length)} switched off` : used.length ? "get every alert" : "nobody is told")}${tile("Last alert", last ? since(last.at) : "None", last ? esc((last.over ? "Over: " : "") + last.title) : "since the server started")}</div>`;
}
function alWhere(c) {
  return c.kind === "email" ? `${c.to.join(", ")}, through ${c.host}:${c.port}` : c.kind === "slack" ? c.urlStart : c.url;
}
function alWent(c) {
  const w = AL.d.sends[c.id] || {};
  return !c.on ? state("info", "Off") : w.error ? state("bad", "Not delivered") : w.sent ? state("ok", `Sent ${since(w.sent)}`) : '<span class="help">Nothing sent yet</span>';
}
function alChannels() {
  const all = AL.d.channels;
  if (!all.length) return empty("alerts", "Nobody is told yet", "Add an email address, a Slack channel or a webhook. Alerts are sent only when there is one.", menuBtn(alKinds(), { text: sign("plus") + "Add channel", cls: "main" }));
  return `<ul class="al-list">${all.map(c => `<li class="${c.on ? "" : "off"}"><span class="al-pic">${sign(AL_KINDS[c.kind]?.[1])}</span><div><b>${esc(c.name)}</b><p class="help cut" title="${esc(alWhere(c))}">${esc(plain(alWhere(c)))}</p></div>${menuBtn([{ text: "Edit", act: "aledit", arg: c.id, sign: "edit" }, "-", { text: "Delete", act: "aldelete", arg: c.id, sign: "trash", danger: true }], { name: `More for ${esc(c.name)}` })}<div class="al-went">${alWent(c)}${AL.d.sends[c.id]?.error && c.on ? `<p class="help">${esc(plain(AL.d.sends[c.id].error))}</p>` : ""}</div>${btn("altest", "Send test", "small", c.id)}</li>`).join("")}</ul>`;
}
const alKinds = () => Object.entries(AL_KINDS).map(([k, [text, s]]) => ({ text, act: "aladd", arg: k, sign: s }));
const alHistory = () => !AL.d.history.length ? '<p class="help">No alert since the server started.</p>'
  : `<ol class="al-past">${AL.d.history.map(h => `<li class="${h.over ? "al-well" : "al-wrong"}"><div><b>${h.over ? "Over: " : ""}${esc(h.title)}</b><time>${esc(storeTime(h.at))}</time></div><p class="help">${esc(plain(h.message))}</p></li>`).join("")}</ol>`;
/** What is looked at, a row each: how it is, its limit, and whether it is on. `k`: the name of the rule. */
const alMark = k => { const on = AL.d.rules[k].on, bad = on && AL.d.active.some(a => a.alert === k); return bad ? badge("Wrong now", "warn") : on ? "" : badge("Off") };
function alRules() {
  const d = AL.d;
  const rows = Object.entries(AL_RULES).map(([k, [title, help, unit, least, most]]) => {
    const r = d.rules[k];
    return `<div class="al-rule al-check"><div><b>${title}</b><span data-almark="${k}">${alMark(k)}</span><p class="help">${help}</p></div><div class="al-now" id="al-see-${k}">${alSeen(k, Number(r.value), r.on)}</div>${unit ? `<label class="al-number"><input type="number" name="value_${k}" value="${Number(r.value)}" min="${least}" max="${most}" required aria-label="${title}: ${unit}"><span class="help">${unit}</span></label>` : ""}<input type="checkbox" role="switch" name="on_${k}" ${r.on ? "checked" : ""} aria-label="${title}"></div>`;
  });
  const hours = Number(d.repeatHours), choices = [...new Set([0, 1, 6, 24, 168, hours])].sort((a, b) => a - b);
  rows.push('<h3>Messages</h3>', `<div class="al-rule"><div><b>Say it again</b><p class="help">While something stays wrong.</p></div><select name="repeatHours" aria-label="Say it again">${choices.map(h => `<option value="${h}" ${h === hours ? "selected" : ""}>${h === 0 ? "Never" : h === 168 ? "Once a week" : h === 24 ? "Once a day" : `Every ${many(h, "hour")}`}</option>`).join("")}</select></div>`);
  rows.push(`<div class="al-rule"><div><b>Say when it is over</b><p class="help">A second message once all is well again.</p></div><input type="checkbox" role="switch" name="resolved" ${d.resolved ? "checked" : ""} aria-label="Say when it is over"></div>`);
  return `<form data-form="alrules" data-keep><div class="al-rules"><div class="al-heads" aria-hidden="true"><span>Check</span><span>Now</span><span>Tell me from</span><span>On</span></div>${rows.join("")}</div>${keepBar("Save")}</form>`;
}
for (const t of ["input", "reset"]) document.addEventListener(t, e => { if (e.target.closest?.("[data-form=alrules]")) setTimeout(alSee) });
/** Shows anew what was saved, but leaves the checks alone while they have changes of their own. */
const alDraw = () => { if (keptForm()) V.alerts.show(); else draw() };
V.alerts = {
  load: async () => { if (ME.auth) await Promise.all([alLoad(), alLook()]) },
  html: () => {
    const title = head("Alerts", "Get told when the disk fills up, a backup fails or a member goes down.", ME.auth && AL.d.channels.length ? menuBtn(alKinds(), { text: sign("plus") + "Add channel", cls: "main" }) : "");
    if (!ME.auth) return title + empty("alerts", "Alerts need a sign-in", "Without one, anybody could make the server send messages. Start it with <code>--auth</code> and create the first user.");
    return title + `<div id="al-now">${alNow()}</div><div id="al-numbers">${alNumbers()}</div>` + `<div class="al-cols">${card("What to look at", alRules(), { cls: "al-what", help: "What is wrong is told once, and again as chosen below. On a replica set, each member looks for itself." })}<div>${card("Where alerts go", `<div id="al-channels">${alChannels()}</div>`, { cls: "al-where" })}${card("History", `<div id="al-history">${alHistory()}</div>`, { help: "Since this server started.", cls: "al-history" })}</div></div>`;
  },
  tick: n => ME.auth && n % 5 === 0 ? [may(alLoad()), alLook()] : [],
  show: () => { if (ME.auth && AL.d) { put("al-now", alNow()); put("al-numbers", alNumbers()); $$("[data-almark]").forEach(e => { const t = alMark(e.dataset.almark); if (e.innerHTML !== t) e.innerHTML = t }); if (!$(".al-where [aria-expanded=true]")) put("al-channels", alChannels()); put("al-history", alHistory()); alSee() } },
};

/** The form for a channel: a new one of a kind, or one that is there. One for email asks in steps, as it has to know a mail server. */
function alEdit(kind, c = {}) {
  const value = (name, label, more = "", v = c[name] ?? "") => `<label>${label}<input name="${name}" value="${esc(v)}" autocomplete="off" spellcheck="false" ${more}></label>`;
  const title = c.id ? `Edit ${esc(c.name)}` : `Add ${AL_KINDS[kind][0].toLowerCase()} channel`, name = value("name", "Name", `maxlength="60" placeholder="${AL_KINDS[kind][0]}"`), ends = toggle("on", c.on ?? true, "Send to this channel") + toggle("test", !c.id, "Send a test when it is saved");
  const to = f => f.get("to").split(/[,;\s]+/).filter(Boolean);
  const save = async f => {
    const channel = { ...c.id ? { id: c.id } : { kind }, name: f.get("name"), on: f.has("on") };
    if (kind === "email") {
      Object.assign(channel, { host: f.get("host"), security: f.get("security"), port: Number(f.get("port")), user: f.get("user"), from: f.get("from"), to: to(f) });
      if (f.get("password")) channel.password = f.get("password");
    } else {
      channel.url = f.get("url");
      if (f.has("renew")) channel.renew = true;
    }
    const r = await alAsk("setChannel", { channel });
    await alLoad(); alDraw();
    if (r.secret) setTimeout(() => ask("Signing secret", `<p>Each message has the header <code>x-kalkidb-signature</code>: <code>t=seconds,v1=</code> and the HMAC-SHA256 of <code>seconds.body</code> with this secret. It is shown only now.</p>${copy(r.secret)}`, "Done", () => {}));
    say("Channel saved.");
    if (f.has("test")) act("altest", r.id);
  };
  if (kind === "email") {
    const security = c.security || "starttls";
    return guide(title, [
      { name: "Mail server", title: "Which mail server sends them?", html: `${value("host", "Mail server", 'required placeholder="smtp.example.com"')}<div class="al-two"><label>Encryption<select name="security">${[["starttls", "STARTTLS"], ["tls", "TLS"], ["none", "None"]].map(([k, t]) => `<option value="${k}" ${k === security ? "selected" : ""}>${t}</option>`).join("")}</select></label>${value("port", "Port", 'type="number" min="1" max="65535" placeholder="587"', c.port ? Number(c.port) : "")}</div>${value("user", "User", 'placeholder="Empty: no sign-in"')}<label>Password<input name="password" type="password" autocomplete="new-password" placeholder="${c.hasPassword ? "Unchanged" : ""}"></label>${c.hasPassword ? '<p class="help">After a change of the server, encryption or user, type the password again.</p>' : ""}` },
      { name: "People", title: "Who gets them?", html: `${value("to", "To", 'required placeholder="ops@example.com, me@example.com"', (c.to || []).join(", "))}${value("from", "From", 'type="email" required placeholder="kalkidb@example.com"')}${name}`, check: f => { const wrong = to(f).find(a => !/^[^@\s]+@[^@\s]+$/.test(a)); if (wrong) throw Error(`${wrong} is not an email address.`) } },
      { name: "Check", title: "Is this right?", html: f => `${facts([["Goes to", esc(to(f).join(", "))], ["From", esc(f.get("from"))], ["Through", `${esc(f.get("host"))}${f.get("port") ? `:${esc(f.get("port"))}` : ""}`], ["Encryption", { starttls: "STARTTLS", tls: "TLS", none: state("warn", "None, others on the way can read it") }[f.get("security")]], ["Signs in as", f.get("user") ? esc(f.get("user")) : "Nobody"]])}${ends}` },
    ], "Save channel", save, { help: AL_KINDS.email[2] });
  }
  ask(title, `<div class="fields">${name}${value("url", kind === "slack" ? "Webhook URL from Slack" : "Address", `type="url" ${c.id && kind === "slack" ? `placeholder="Unchanged: ${esc(c.urlStart)}"` : `required placeholder="${kind === "slack" ? "https://hooks.slack.com/services/…" : "https://example.com/alerts"}"`}`, c.url ?? "")}${kind === "webhook" && c.id ? toggle("renew", false, "New signing secret", "The old one stops working.") : ""}${ends}</div>`, "Save", save, "main", { shape: "sheet", help: AL_KINDS[kind][2] });
}
const alOf = id => AL.d.channels.find(c => c.id === id);
Object.assign(ACT, {
  aladd: kind => alEdit(kind),
  aledit: id => alEdit(alOf(id).kind, alOf(id)),
  altest: async (id, b) => {
    if (b) b.disabled = true;
    try {
      const r = await alAsk("test", { id });
      await alLoad(); put("al-channels", alChannels());
      say(r.sent ? "Test sent." : `Not delivered: ${r.error}`);
    } finally { if (b) b.disabled = false }
  },
  aldelete: id => ask(`Delete ${esc(alOf(id).name)}?`, "<p>No more alerts are sent there.</p>", "Delete", async () => { await alAsk("deleteChannel", { id }); await alLoad(); alDraw(); say("Channel deleted.") }, "danger"),
});
Object.assign(FORMS, {
  alrules: async f => {
    const rules = Object.fromEntries(Object.entries(AL_RULES).map(([k, r]) => [k, { on: f.has("on_" + k), ...r[2] ? { value: Number(f.get("value_" + k)) } : {} }]));
    await alAsk("setRules", { rules, repeatHours: Number(f.get("repeatHours")), resolved: f.has("resolved") });
    await alLoad(); draw(); say("Saved.");
  },
});
