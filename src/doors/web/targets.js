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
const waits = t => Number(t.waiting || 0);
const how = t => !t.on ? state("info", "Paused") : t.failing ? state("bad", "Failing") : state("ok", t.told ? `Sent ${since(t.told)}` : "On");
const adds = () => menuBtn(Object.entries(KINDS).map(([k, [name, s]]) => ({ text: name, act: "tgadd", arg: k, sign: s })), { text: sign("plus") + "Add target", cls: "main" });
const menu = t => menuBtn([F.writes && { text: "Send test", act: "tgtest", arg: t.name, sign: "arrow" }, F.writes && { text: "Edit", act: "tgedit", arg: t.name, sign: "edit" }, F.writes && { text: t.on ? "Pause" : "Resume", act: "tgon", arg: t.name, sign: t.on ? "pause" : "play" }, F.writes && t.kind === "webhook" && { text: "New signing secret", act: "tgrenew", arg: t.name, sign: "api-keys" }, { text: "Copy ARN", act: "copy", arg: t.arn, sign: "copy" }, F.writes && "-", F.writes && { text: "Delete", act: "tgdelete", arg: t.name, sign: "trash", danger: true }], { name: "More for " + esc(t.name) });
const toBucket = b => `<a href="${esc(hrefTo("files", b))}">${text(b)}</a>`;
const usedBy = (t, most = 2) => t.buckets.length ? `${t.buckets.slice(0, most).map(toBucket).join(", ")}${t.buckets.length > most ? ` and ${num(t.buckets.length - most)} more` : ""}` : '<span class="help">None yet</span>';
const row = t => {
  const [kind, look, , place] = KINDS[t.kind], ill = t.on && t.failing;
  return `<tr data-act="tgshow" data-arg="${esc(t.name)}"><td>${stName(look, bkOpener(text(t.name)), kind, !t.on ? "" : ill ? "bad" : "ok")}</td><td><div class="tg-to"><span class="cut" title="${text(place(t))}">${text(place(t))}</span>${ill ? `<span class="err">${text(t.failing.why)}</span>` : ""}</div></td><td class="st-less"><span>${usedBy(t)}</span></td><td class="n">${waits(t) ? `<b>${num(waits(t))}</b>` : '<span class="help">0</span>'}</td><td class="nowrap">${how(t)}</td><td class="n">${menu(t)}</td></tr>`;
};
function numbers() {
  const ill = T.all.filter(t => t.on && t.failing).length, off = T.all.filter(t => !t.on).length, buckets = new Set(T.all.flatMap(t => t.buckets)).size, n = T.all.reduce((n, t) => n + waits(t), 0);
  return numberRow([["Targets", num(T.all.length), off ? `${num(off)} paused` : "all are on"], ["Buckets that send", num(buckets), F.buckets ? `of ${num(F.buckets.length)}` : ""], ["Messages waiting", num(n), n ? "kept for up to a day" : "all delivered"], ["Failing", num(ill), ill ? state("bad", "see below") : "none"]]);
}
const list = () => T.wrong ? alert(T.wrong, "info") : !T.all.length ? `<section class="st-none">${blank("targets", "No targets yet", "Queues, databases and web addresses that are told of each file that is stored or deleted.", F.writes ? adds() : "", [["Add a target", "Kafka, Redis, PostgreSQL, RabbitMQ or a webhook."], ["Send a test", "So you know that its messages arrive."], ["Choose what it is told of", "In the settings of a bucket, under Events."]])}</section>`
  : numbers() + table(["Target", "Sends to", '<th class="st-less">Buckets</th>', ">Waiting", "State", ""], T.all.map(row), "", "st-table") + '<p class="help">A bucket sends to them once it has a rule, under Events in its settings. While a target is away or paused, messages wait for up to a day.</p>';
/** One target in the panel at the side. */
function show(t, tr) {
  const [kind, look, , place, fields] = KINDS[t.kind], n = t.buckets.length;
  openSide(text(t.name), `${F.writes ? `<div class="row">${btn("tgtest", "Send test", "main", t.name)}${btn("tgedit", "Edit", "", t.name)}${btn("tgon", t.on ? "Pause" : "Resume", "", t.name)}</div>` : ""}${t.on && t.failing ? alert(`<b>Failing${t.failing.since ? ` since ${storeTime(t.failing.since)}` : ""}.</b> ${text(t.failing.why)} It is tried again by itself.`) : ""}
${stWay([{ look: "buckets", name: n === 1 ? text(t.buckets[0]) : many(n, "bucket"), help: n ? "Files stored or deleted" : "None sends to it yet" }, { look, name: kind, help: text(place(t)), kind: !t.on ? "warn" : t.failing ? "bad" : "ok" }], t.on && !t.failing && n ? "" : "off")}
${numberRow([["Waiting", num(waits(t)), many(waits(t), "message").replace(/^\S+ /, "")], ["Last delivered", t.told ? since(t.told) : "–", t.told ? "" : "not since server start"]])}
${facts([["State", how(t)], ...fields.filter(([k]) => t[k]).map(([k, label, m]) => [label, m.of ? text((m.of.find(([v]) => v === t[k]) || [, t[k]])[1]) : `<span class="mono">${text(t[k])}</span>`]), t.kind !== "webhook" && ["Encrypted", t.tls ? "Yes, with TLS" : "No"], ["Buckets", usedBy(t, 20)], ["Name for S3", `<code>${text(t.arn)}</code>`]])}
${F.writes ? stEnd("Delete this target", n ? "Delete the rules of its buckets first." : "What still waits for it is thrown away.", btn("tgdelete", "Delete", "danger", t.name)) : ""}`, tr);
}
V.targets = {
  load: async () => { if (ME.auth) await Promise.all([load(), F.buckets ? null : may(askFiles("buckets").catch(() => null)).then(r => { if (r) { F.buckets = r.buckets; F.writes = r.writes } })]) },
  html: () => {
    const title = head("Event targets", "Queues, databases and addresses that are told when files in your buckets change.", ME.auth && T.all?.length && F.writes ? adds() : "");
    if (!ME.auth) return title + alert("Targets need a sign-in, so that nobody else can make the server send messages. Start it with <code>--auth</code>.", "info");
    return title + `<div id="tg-list" class="st-page">${list()}</div>`;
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
    closeSide(); await load(); draw();
    if (r.secret) setTimeout(() => secretShown(r.secret)); else say(t ? "Target saved." : "Target added. Send a test to check it.");
  }, "main", { shape: "sheet", help: about });
}
Object.assign(ACT, {
  tgshow: (name, tr) => show(named(name), tr),
  tgadd: kind => edit(kind),
  tgedit: name => edit(named(name).kind, named(name)),
  tgtest: async (name, b) => {
    b.disabled = true;
    try { const r = await target("test", { name }); say(r.told ? "The test message was taken." : `The test message was not taken. ${plain(r.why || "")}`) } finally { b.disabled = false }
  },
  tgon: async name => { const on = !named(name).on; await target("update", { target: { name, on } }); closeSide(); await load(); draw(); say(on ? "Resumed. What waited is sent now." : "Paused. Messages wait for up to a day.") },
  tgrenew: name => ask("Make a new secret?", `<p>The secret that ${text(name)} has now ends at once. Your program needs the new one to check messages.</p>`, "Make a new secret", async () => { const r = await target("renew", { name }); await load(); setTimeout(() => secretShown(r.secret)) }),
  tgdelete: name => ask(`Delete ${text(name)}?`, named(name).buckets.length ? `<p>It is still used by ${named(name).buckets.map(b => `<b>${text(b)}</b>`).join(", ")}. Delete the rules there first, under Events in the bucket's settings.</p>` : "<p>What still waits for it is thrown away.</p>", "Delete target", async () => { await target("delete", { name }); closeSide(); await load(); draw(); say("Target deleted.") }, "danger"),
});
})();
