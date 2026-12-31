"use strict";
// The page Event targets: the queues, databases and addresses that are told of changed files. Which files, each bucket says in its settings
// (bucket.js). The command manageFileTargets has it all (src/doors/files/events/targets). It is in a function of its own, because all scripts
// share their names.

(() => {
SIGNS.targets = '<path d="M3 12h7M10 12l5-6h6M10 12l5 6h6M10 12h11M18.5 3.5L21 6l-2.5 2.5M18.5 9.5L21 12l-2.5 2.5M18.5 15.5L21 18l-2.5 2.5"/>';
/** Each kind: its name, its sign, what it is good for, where its messages go, and its fields: name, label, and more of each. */
const KINDS = {
  kafka: ["Kafka", "logs", "One message for each change, in a topic. Changes of one file stay in order.", t => `${t.host}, topic ${t.topic}`, [
    ["host", "Brokers", { hint: "kafka1.example.com:9092, kafka2.example.com:9092", help: "With commas between them.", must: true }], ["topic", "Topic", { hint: "files", must: true }],
    ["mechanism", "Sign-in", { of: [["PLAIN", "PLAIN"], ["SCRAM-SHA-256", "SCRAM-SHA-256"], ["SCRAM-SHA-512", "SCRAM-SHA-512"]], help: "Only used with a user." }], ["user", "User", { hint: "Empty: no sign-in" }]]],
  redis: ["Redis", "index", "A list or a stream to read from, or a hash that mirrors the bucket.", t => `${t.host}, ${t.format} ${t.key}`, [
    ["host", "Server", { hint: "redis.example.com:6379", must: true }], ["key", "Key", { hint: "file-events", must: true }],
    ["format", "Write to", { of: [["list", "A list: each change is added at its end"], ["stream", "A stream: each change is an entry"], ["hash", "A hash: one field for each file that is there"]] }], ["database", "Database number", { hint: "0", usual: "0" }], ["user", "User", { hint: "Empty: the default user" }]]],
  postgresql: ["PostgreSQL", "databases", "A table with every change, or one that mirrors the bucket.", t => `${t.host}, table ${t.database}.${t.table}`, [
    ["host", "Server", { hint: "db.example.com:5432", must: true }], ["database", "Database", { hint: "shop", must: true }], ["table", "Table", { hint: "file_events", must: true, help: "It is made if it isn't there." }],
    ["format", "Write", { of: [["log", "A log: one row for each change"], ["mirror", "A mirror: one row for each file that is there"]] }], ["user", "User", { must: true }]]],
  amqp: ["RabbitMQ", "both", "One message for each change, into a queue or to an exchange.", t => `${t.host}, ${t.exchange ? `exchange ${t.exchange}` : `queue ${t.routingKey}`}`, [
    ["host", "Server", { hint: "rabbit.example.com:5672", must: true }], ["exchange", "Exchange", { hint: "Empty: straight into a queue" }], ["routingKey", "Queue or routing key", { hint: "files", help: "Without an exchange, the name of the queue. It has to be there." }],
    ["vhost", "Virtual host", { hint: "/", usual: "/" }], ["user", "User", { hint: "guest", usual: "guest" }]]],
  webhook: ["Webhook", "link", "A signed message to an address of yours, for several buckets.", t => t.url, [["url", "Address", { hint: "https://shop.example/files-changed", must: true, type: "url" }]]],
};
const T = { all: null, wrong: "" };
const target = (what, more = {}) => cmd("admin", { manageFileTargets: what, ...more });
const load = async () => { try { T.all = (await look("admin", { manageFileTargets: "list" })).targets; T.wrong = "" } catch (e) { if (e.code !== 13) throw e; T.all = []; T.wrong = "Your user may not see where files are told of. " + WHO_GIVES } };
const named = name => T.all.find(t => t.name === name);
const text = s => esc(plain(String(s ?? "")));
const how = t => !t.on ? state("info", "Paused") : t.failing ? state("bad", "Failing") : state("ok", t.told ? `Sent ${since(t.told)}` : "On");
const adds = () => menuBtn(Object.entries(KINDS).map(([k, [name, s]]) => ({ text: name, act: "tgadd", arg: k, sign: s })), { text: sign("plus") + "Add target", cls: "main" });
const row = t => {
  const [kind, look, , place] = KINDS[t.kind], waits = Number(t.waiting || 0);
  return `<li><span class="tg-pic">${sign(look)}</span><div><b>${text(t.name)}</b> <span class="help">${kind}</span><p class="help cut" title="${text(place(t))}">${text(place(t))}</p>
<p class="help">${t.buckets.length ? `Used by ${t.buckets.slice(0, 5).map(b => `<a href="${esc(hrefTo("files", b))}">${text(b)}</a>`).join(", ")}${t.buckets.length > 5 ? ` and ${num(t.buckets.length - 5)} more` : ""}` : "No bucket sends to it yet"}${waits ? ` · ${many(waits, "message")} waiting` : ""}</p>${t.on && t.failing ? `<p class="err">${text(t.failing.why)}</p>` : ""}</div>
<span>${how(t)}</span><div class="row">${F.writes ? btn("tgtest", "Send test", "small", t.name) : ""}${menuBtn([F.writes && { text: "Edit", act: "tgedit", arg: t.name, sign: "edit" }, F.writes && { text: t.on ? "Pause" : "Resume", act: "tgon", arg: t.name, sign: t.on ? "pause" : "play" }, F.writes && t.kind === "webhook" && { text: "New signing secret", act: "tgrenew", arg: t.name, sign: "api-keys" }, { text: "Copy ARN", act: "copy", arg: t.arn, sign: "copy" }, F.writes && "-", F.writes && { text: "Delete", act: "tgdelete", arg: t.name, sign: "trash", danger: true }], { name: "More for " + esc(t.name) })}</div></li>`;
};
const list = () => T.wrong ? alert(T.wrong, "info") : !T.all.length ? empty("targets", "No targets yet", "Add a queue, a database or a web address. Then choose in the settings of a bucket what it is told of.", F.writes ? adds() : "")
  : `<ul class="tg-list">${T.all.map(row).join("")}</ul>`;
V.targets = {
  load: async () => { if (ME.auth) await Promise.all([load(), F.buckets ? null : may(askFiles("buckets").catch(() => null)).then(r => { if (r) { F.buckets = r.buckets; F.writes = r.writes } })]) },
  html: () => {
    const title = head("Event targets", "Queues, databases and addresses that are told when files in your buckets change.", ME.auth && T.all?.length && F.writes ? adds() : "");
    if (!ME.auth) return title + alert("Targets need a sign-in, so that nobody else can make the server send messages. Start it with <code>--auth</code>.", "info");
    return title + card("Targets", `<div id="tg-list">${list()}</div>`, { help: T.all.length ? "A bucket sends to them once it has a rule, under Events in its settings. While a target is away or paused, messages wait for up to a day." : "" });
  },
  tick: n => ME.auth && n % 5 === 0 ? [may(load())] : [],
  // (what is drawn anew would close a menu that is open)
  show: () => { if (ME.auth && T.all && !$("#pop:popover-open") && !$("#tg-list")?.contains(document.activeElement)) put("tg-list", list()) },
};

const field = (t, [name, label, m]) => {
  const now = t[name] ?? m.usual ?? "", help = m.help ? `<span class="help">${m.help}</span>` : "";
  if (m.of) return `<label>${label}<select name="${name}">${m.of.map(([v, text]) => `<option value="${v}" ${v === now ? "selected" : ""}>${text}</option>`).join("")}</select>${help}</label>`;
  return `<label>${label}<input name="${name}" ${m.type ? `type="${m.type}"` : ""} value="${esc(now)}" placeholder="${m.hint || ""}" autocomplete="off" autocapitalize="off" spellcheck="false" ${m.must ? "required" : ""}>${help}</label>`;
};
const secretShown = secret => ask("Signing secret", `${alert("<b>Copy the secret now.</b> It is never shown again.", "warn")}<p>Your program checks with it that a message comes from this server.</p>${copy(secret)}`, "I have the secret", () => {});
/** The form of a target: a new one of a kind, or one that is there. */
function edit(kind, t) {
  const [name, , about, , fields] = KINDS[kind], web = kind === "webhook";
  ask(t ? `Edit ${text(t.name)}` : `Add ${name}`, `<div class="fields">${t ? "" : `<label>Name<input name="name" placeholder="${kind === "amqp" ? "rabbit" : kind}-files" maxlength="64" pattern="[A-Za-z0-9_\\-]+" autocomplete="off" autocapitalize="off" spellcheck="false" required><span class="help">Letters, digits, dashes and _. It can't be changed later.</span></label>`}
${fields.map(f => field(t || {}, f)).join("")}${web ? "" : `<label>Password<input name="password" type="password" autocomplete="new-password" placeholder="${t?.hasPassword ? "Unchanged" : ""}">${t?.hasPassword ? '<span class="help">After a change of the server, encryption or user, type it again.</span>' : ""}</label>${toggle("tls", t ? t.tls : false, "Encrypt with TLS", "The server's certificate is checked. Without this, a password goes only to addresses named in --fileEventsTo.")}`}</div>`, "Save", async f => {
    const d = { name: t ? t.name : f.get("name").trim(), ...t ? {} : { kind } };
    for (const [k, , m] of fields) d[k] = f.get(k).trim() || m.usual || "";
    if (!web) { d.tls = f.has("tls"); if (f.get("password")) d.password = f.get("password") }
    const r = await target(t ? "update" : "create", { target: d });
    await load(); draw();
    if (r.secret) setTimeout(() => secretShown(r.secret)); else say(t ? "Target saved." : "Target added. Send a test to check it.");
  }, "main", { shape: "sheet", help: about });
}
Object.assign(ACT, {
  tgadd: kind => edit(kind),
  tgedit: name => edit(named(name).kind, named(name)),
  tgtest: async (name, b) => {
    b.disabled = true;
    try { const r = await target("test", { name }); say(r.told ? "The test message was taken." : `The test message was not taken. ${plain(r.why || "")}`) } finally { b.disabled = false }
  },
  tgon: async name => { const on = !named(name).on; await target("update", { target: { name, on } }); await load(); draw(); say(on ? "Resumed. What waited is sent now." : "Paused. Messages wait for up to a day.") },
  tgrenew: name => ask("Make a new secret?", `<p>The secret that ${text(name)} has now ends at once. Your program needs the new one to check messages.</p>`, "Make a new secret", async () => { const r = await target("renew", { name }); await load(); setTimeout(() => secretShown(r.secret)) }),
  tgdelete: name => ask(`Delete ${text(name)}?`, named(name).buckets.length ? `<p>It is still used by ${named(name).buckets.map(b => `<b>${text(b)}</b>`).join(", ")}. Delete the rules there first, under Events in the bucket's settings.</p>` : "<p>What still waits for it is thrown away.</p>", "Delete target", async () => { await target("delete", { name }); await load(); draw(); say("Target deleted.") }, "danger"),
});
})();
