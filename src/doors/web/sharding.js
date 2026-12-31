"use strict";
// The page Sharding. A router (--configdb) is where a sharded cluster is managed: its shards, the balancer, and where each collection
// and database is. On any other server the page says what a sharded cluster is, and where to go.

(() => {
SIGNS.sharding ??= '<rect x="3" y="3" width="5" height="18" rx="1.5"/><rect x="9.5" y="3" width="5" height="18" rx="1.5"/><rect x="16" y="3" width="5" height="18" rx="1.5"/>';

/** The documents of a command's answer as Maps: a chunk's bounds go back to the server just as they came, so their fields keep their order and types. */
const rows = async (db, command) => answered(await api("look", { ...command, $db: db }, ["firstBatch"])).cursor.firstBatch;
/** A value as one text, to find a collection's chunks by its UUID. */
const key = v => show(v);
async function loadSharding() {
  const hello = await look("admin", { hello: 1 });
  D.sh = { router: hello.msg === "isdbgrid" };
  if (!D.sh.router) {
    D.sh.argv = (await may(look("admin", { getCmdLineOpts: 1 })))?.argv || [];
    return;
  }
  const all = (find, more = {}) => rows("config", { find, batchSize: 10000, singleBatch: true, ...more });
  const [shards, balancer, colls, dbs, counts, sizes] = await Promise.all([look("admin", { listShards: 1 }).then(r => r.shards), may(look("admin", { balancerStatus: 1 })), may(all("collections", { sort: { _id: 1 } })), may(all("databases", { sort: { _id: 1 } })),
    may(rows("config", { aggregate: "chunks", pipeline: [{ $group: { _id: { u: "$uuid", s: "$shard" }, n: { $sum: 1 } } }], cursor: { batchSize: 10000 } })), may(rows("admin", { aggregate: 1, pipeline: [{ $shardedDataDistribution: {} }], cursor: { batchSize: 10000 } }))]);
  const chunks = new Map();
  for (const c of counts || []) { const u = key(c.get("_id").get("u")); chunks.set(u, (chunks.get(u) || new Map()).set(c.get("_id").get("s"), Number(c.get("n")))) }
  const docs = new Map((sizes || []).map(s => [s.get("ns"), new Map(s.get("shards").map(x => [x.get("shardName"), Number(x.get("numOwnedDocuments"))]))]));
  Object.assign(D.sh, {
    shards, balancer, dbs: (dbs || []).filter(d => d.get("_id") !== "config"),
    colls: (colls || []).filter(c => !c.get("unsplittable") && !c.get("_id").startsWith("config.")).map(c => ({ ns: c.get("_id"), uuid: c.get("uuid"), key: c.get("key"), unique: c.get("unique"), balanced: !c.get("noBalance"), chunks: chunks.get(key(c.get("uuid"))) || new Map(), docs: docs.get(c.get("_id")) })),
  });
}
const total = m => [...m?.values() || []].reduce((a, b) => a + b, 0);
const balancing = () => D.sh.balancer?.mode !== "off";
const names = () => D.sh.shards.map(s => s._id);
const chunksAt = id => D.sh.colls.reduce((n, c) => n + (c.chunks.get(id) || 0), 0);
const options = (all, not) => all.filter(s => s !== not).map(s => `<option value="${esc(s)}">${esc(s)}</option>`).join("");

// ---- the page ----
function elsewhere() {
  const argv = D.sh.argv, shard = argv.includes("--shardsvr"), config = argv.includes("--configsvr");
  const title = head("Sharding", "Spreads collections over several replica sets.");
  if (shard || config) return title + empty("sharding", shard ? "This server is a shard" : "This server keeps the cluster's settings", "A sharded cluster is managed at a router. Open the dashboard of one of its routers, the servers started with --configdb.");
  return title + `<div class="empty"><span class="mark">${sign("sharding")}</span><h2>This server is not part of a sharded cluster</h2><p class="help">Shard when one replica set can no longer hold the data or take the writes. A cluster has config servers, two or more shards, and routers that programs connect to.</p><ol class="a-steps">${[
    ["Start the config servers", "A replica set of their own.", "kalkidb --configsvr --replSet config --port 27019 --dbpath /data/config"],
    ["Start each shard", "One replica set for each.", "kalkidb --shardsvr --replSet a --port 27018 --dbpath /data/a"],
    ["Start a router", "Then open its dashboard, at this page, and add the shards there.", "kalkidb --configdb config/localhost:27019 --port 27017"],
  ].map(([t, text, command]) => `<li><div><h3>${t}</h3><p class="help">${text}</p>${copy(command)}</div></li>`).join("")}</ol><p class="help">Begin each replica set with <code>rs.initiate()</code> before the router uses it.</p></div>`;
}
function shardTable() {
  return table(["Shard", "Members", "State", ">Chunks", "Zones", ""], D.sh.shards.map(s => {
    const [set, hosts = ""] = s.host.split("/");
    return `<tr><td><b>${esc(s._id)}</b>${set !== s._id ? ` <span class="help">${esc(set)}</span>` : ""}</td><td class="mono">${esc(hosts.split(",").join(", "))}</td><td>${s.draining ? state("warn", "Draining") : state("ok", "In use")}</td><td class="n">${num(chunksAt(s._id))}</td><td>${(s.tags || []).map(t => `<span class="tag">${esc(t)}</span>`).join(" ") || '<span class="help">None</span>'}</td><td>${menuBtn([
      s.draining && { text: "Check or finish removal", act: "shfinish", arg: s._id, sign: "refresh" }, { text: "Add to a zone", act: "shzone", arg: s._id, sign: "plus" }, ...(s.tags || []).map(t => ({ text: `Take out of zone ${esc(t)}`, act: "shunzone", arg: `${s._id}\n${t}`, sign: "close" })),
      !s.draining && { text: "Remove shard", act: "shdrain", arg: s._id, sign: "trash", danger: true }], { name: `Actions for ${esc(s._id)}` })}</td></tr>`;
  }), "No shards yet. Add one, and collections can be spread over it.");
}
const spread = (c, of) => [...of?.entries() || []].filter(([, n]) => n).sort().map(([s, n]) => `<span class="tag">${esc(s)} ${short(n)}</span>`).join(" ") || '<span class="help">–</span>';
function collTable() {
  return table(["Collection", "Shard key", "Chunks per shard", "Documents per shard", "Balancing"], D.sh.colls.map((c, i) => `<tr data-act="shcoll" data-arg="${i}" tabindex="0"><td><b>${esc(c.ns)}</b></td><td class="mono">${esc(show(c.key))}${c.unique ? ' <span class="tag">unique</span>' : ""}</td><td>${spread(c, c.chunks)}</td><td>${spread(c, c.docs)}</td><td>${c.balanced ? "On" : state("warn", "Off")}</td></tr>`), "No collection is sharded yet.");
}
const dbTable = () => table(["Database", "Shard of its unsharded collections", ""], D.sh.dbs.map(d => `<tr><td><b>${esc(d.get("_id"))}</b></td><td>${esc(d.get("primary"))}</td><td>${names().length > 1 ? menuBtn([{ text: "Move to another shard", act: "shmovedb", arg: d.get("_id"), sign: "arrow" }], { name: `Actions for ${esc(d.get("_id"))}` }) : ""}</td></tr>`), "No database yet.");
function sharding() {
  const s = D.sh;
  if (!s?.router) return s ? elsewhere() : "";
  const draining = s.shards.filter(x => x.draining).length, on = balancing();
  return head("Sharding", "This router spreads collections over the shards.", btn("reload", "Refresh") + btn("shadd", sign("plus") + "Add shard", s.shards.length ? "" : "main"))
    + (draining && !on ? alert("<b>A shard can't be emptied while the balancer is off.</b> Turn it on.", "warn") : "")
    + `<div class="tiles strip">${[["Shards", num(s.shards.length), draining ? `${num(draining)} draining` : "in use"], ["Sharded collections", num(s.colls.length), `${many(s.colls.reduce((n, c) => n + total(c.chunks), 0), "chunk")}`], ["Balancer", on ? "On" : "Off", !on ? "chunks stay where they are" : s.balancer?.inBalancerRound ? "moving now" : "evens out the shards"]].map(a => tile(...a)).join("")}</div>`
    + card("Shards", shardTable())
    + card("Balancer", toggle("balancer", on, "Move chunks by itself", "It evens out the shards, follows zones and empties a shard that is removed. Turning it off waits for the move under way.", 'value="1" data-change="shbalance"'))
    + card("Sharded collections", collTable(), { right: s.shards.length ? btn("shshard", "Shard a collection", "small") : "" })
    + card("Databases", dbTable());
}

// ---- one collection ----
const bound = v => `<code>${esc(show(v))}</code>`;
/** A range of the shard key, what there is to say of it, and what changes it. */
const range = (x, about, control) => setting(`${bound(x.get("min"))} to ${bound(x.get("max"))}`, about, control);
async function openColl(i) {
  const c = D.sh.colls[i];
  const [chunks, zones] = await Promise.all([rows("config", { find: "chunks", filter: { uuid: c.uuid }, sort: { min: 1 }, limit: 200, batchSize: 200, singleBatch: true }), rows("config", { find: "tags", filter: { ns: c.ns }, sort: { min: 1 }, batchSize: 200, singleBatch: true })]);
  D.sh.open = { i, c, chunks, zones };
  const n = total(c.chunks);
  openSide(esc(c.ns), `<p class="help">Shard key <code>${esc(show(c.key))}</code>. A chunk is a range of it, kept on one shard.</p>
${toggle("collbalance", c.balanced, "Balance this collection", "Off keeps its chunks where they are.", `value="${i}" data-change="shcollbal"`)}
<section><h3>${many(n, "chunk")}</h3>${n > chunks.length ? `<p class="help">The first ${num(chunks.length)} are shown.</p>` : ""}<div class="settings-list">${chunks.map((x, j) => range(x, `On shard ${esc(x.get("shard"))}`, menuBtn([names().length > 1 && { text: "Move to another shard", act: "shmove", arg: j, sign: "arrow" }, { text: "Split", act: "shsplit", arg: j, sign: "both" }], { name: "Actions for this chunk" }))).join("")}</div></section>
<section><div class="head"><h3>Zone ranges</h3>${btn("shrange", "Add range", "small")}</div>${zones.length ? `<div class="settings-list">${zones.map((z, j) => range(z, `Zone ${esc(z.get("tag"))}`, signBtn("shunrange", "trash", "Remove range", j, "ghost small"))).join("")}</div>` : '<p class="help">None. A range keeps part of the collection on the shards of a zone.</p>'}</section>`);
}
/** After a change: what the page and the panel show is loaded again. */
async function refresh(text, reopen) {
  const ns = reopen && D.sh.open?.c.ns;
  await again();
  say(text);
  const i = ns ? D.sh.colls?.findIndex(c => c.ns === ns) : -1;
  if (i >= 0) await openColl(i);
}
const run = c => cmd("admin", c);

Object.assign(ACT, {
  shadd: () => ask("Add shard", `<p>Start its servers with <code>--shardsvr --replSet &lt;name&gt;</code> and begin that set first.</p><label>Set and address<input name="at" class="mono" autocomplete="off" autocapitalize="none" spellcheck="false" placeholder="b/other-machine:27018" required><span class="help">The name of the replica set, a slash, and one member or more.</span></label><p class="help">Its databases become part of the cluster. A name that the cluster has already is refused.</p>`, "Add shard", async f => {
    const r = await run({ addShard: f.get("at").trim() });
    await refresh(`Shard ${r.shardAdded} added.`);
  }),
  shdrain: id => sure(`Remove shard ${esc(id)}?`, "The balancer moves its data to the other shards, which takes time and load. <b>Once begun, this can't be cancelled.</b> Afterwards, finish here, in this shard's menu.", id, "Remove shard", async () => {
    if (!balancing()) throw Error("Turn the balancer on first. It is what empties the shard.");
    const r = await run({ removeShard: id });
    await refresh(removal(r));
  }),
  shfinish: async id => {
    const r = await run({ removeShard: id });
    await again();
    ask(`Removal of ${esc(id)}`, `<p>${esc(removal(r))}</p>${r.dbsToMove?.length ? `<p>These databases have unsharded collections there: <b>${r.dbsToMove.map(esc).join(", ")}</b>. Move each to another shard, in the list of databases.</p>` : ""}`, "Close", () => {});
  },
  shbalance: async () => {
    const on = !balancing();
    try { await run(on ? { balancerStart: 1 } : { balancerStop: 1 }) } finally { await again() }
    $("[role=switch][name=balancer]")?.focus();
    say(`Balancer ${on ? "on" : "off"}.`);
  },
  shzone: id => ask(`Add ${esc(id)} to a zone`, '<label>Zone<input name="zone" autocomplete="off" spellcheck="false" required><span class="help">A name of your choice, such as EU. A range of a collection\'s shard key can then be kept in it.</span></label>', "Add to zone", async f => { await run({ addShardToZone: id, zone: f.get("zone").trim() }); await refresh("Added to the zone.") }),
  shunzone: a => { const [id, zone] = a.split("\n"); ask(`Take ${esc(id)} out of zone ${esc(zone)}?`, "<p>Data of the zone may move off this shard.</p>", "Take out", async () => { await run({ removeShardFromZone: id, zone }); await refresh("Taken out of the zone.") }) },
  shshard: () => ask("Shard a collection", `<label>Collection<input name="ns" class="mono" autocomplete="off" autocapitalize="none" spellcheck="false" placeholder="shop.orders" required><span class="help">Database, a dot, and collection.</span></label><label>Shard key<input name="key" class="mono" autocomplete="off" autocapitalize="none" spellcheck="false" placeholder='{ customerId: "hashed" }' required><span class="help">1 keeps ranges together, "hashed" spreads them evenly. A collection with data needs an index on the key first.</span></label>${toggle("unique", false, "Values of the key are unique")}<p class="help">Choose with care: changing the key later rewrites the whole collection.</p>`, "Shard collection", async f => {
    const ns = f.get("ns").trim();
    if (!/^[^.]+\..+$/.test(ns)) throw Error("Give the database, a dot, and the collection.");
    await run({ shardCollection: ns, key: parseDoc(f.get("key"), "A shard key"), unique: f.has("unique") });
    await refresh(`${ns} is sharded.`);
  }),
  shmovedb: db => ask(`Move database ${esc(db)}`, `<p>Its unsharded collections are copied to the other shard. <b>Writes to them wait until that is done.</b></p><label>To shard<select name="to">${options(names(), D.sh.dbs.find(d => d.get("_id") === db).get("primary"))}</select></label>`, "Move database", async f => { await run({ movePrimary: db, to: f.get("to") }); await refresh(`${db} moved.`) }),
  shcoll: openColl,
  shcollbal: async i => {
    const c = D.sh.colls[i], on = !c.balanced;
    await run({ configureCollectionBalancing: c.ns, enableBalancing: on });
    await refresh(`Balancing of ${c.ns} ${on ? "on" : "off"}.`, true);
  },
  shmove: j => {
    const { c, chunks } = D.sh.open, x = chunks[j];
    ask("Move chunk", `<p>From ${bound(x.get("min"))} up to ${bound(x.get("max"))}, on shard <b>${esc(x.get("shard"))}</b>. The data is copied while the collection stays in use, and writes to the range pause briefly at the end.</p><label>To shard<select name="to">${options(names(), x.get("shard"))}</select></label>${c.balanced && balancing() ? '<p class="help">The balancer may move it again.</p>' : ""}`, "Move chunk", async f => {
      await run({ moveChunk: c.ns, bounds: [x.get("min"), x.get("max")], to: f.get("to") });
      await refresh("Chunk moved.", true);
    });
  },
  shsplit: j => {
    const { c, chunks } = D.sh.open, x = chunks[j];
    ask("Split chunk", `<p>From ${bound(x.get("min"))} up to ${bound(x.get("max"))}. No data moves.</p><label>Split at<input name="at" class="mono" autocomplete="off" spellcheck="false" placeholder="${esc(show(c.key))}"><span class="help">A value of the shard key. Leave empty to split in the middle of its documents.</span></label>`, "Split chunk", async f => {
      const at = f.get("at").trim();
      await run({ split: c.ns, ...at ? { middle: parseDoc(at, "A value of the key") } : { bounds: [x.get("min"), x.get("max")] } });
      await refresh("Chunk split.", true);
    });
  },
  shrange: () => {
    const { c } = D.sh.open, zones = [...new Set(D.sh.shards.flatMap(s => s.tags || []))];
    if (!zones.length) return say("Add a shard to a zone first, in its menu.");
    const field = (name, label) => `<label>${label}<input name="${name}" class="mono" autocomplete="off" spellcheck="false" placeholder="${esc(show(c.key))}" required></label>`;
    ask("Add zone range", `<p>Documents whose key is in the range are kept on the shards of the zone, and move there.</p>${field("min", "From")}${field("max", "Up to, not included")}<label>Zone<select name="zone">${options(zones)}</select></label>`, "Add range", async f => {
      await run({ updateZoneKeyRange: c.ns, min: parseDoc(f.get("min"), "A value of the key"), max: parseDoc(f.get("max"), "A value of the key"), zone: f.get("zone") });
      await refresh("Range added.", true);
    });
  },
  shunrange: j => {
    const { c, zones } = D.sh.open, z = zones[j];
    ask("Remove zone range?", `<p>From ${bound(z.get("min"))} up to ${bound(z.get("max"))}. The data may then be on any shard.</p>`, "Remove range", async () => {
      await run({ updateZoneKeyRange: c.ns, min: z.get("min"), max: z.get("max"), zone: null });
      await refresh("Range removed.", true);
    });
  },
});
/** What the server says about a removal, in words. */
const removal = r => r.state === "completed" ? `Shard ${r.shard} is removed.` : r.state === "ongoing" ? `Still moving: ${many(r.remaining.chunks, "chunk")} and ${many(r.remaining.dbs, "database")} left.` : "Removal has begun. The data moves now.";

V.sharding = { load: loadSharding, html: sharding };
})();
