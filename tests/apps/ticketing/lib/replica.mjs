// Applies change events to a copy of the database in memory, and says when an event does not fit what came before.
import { BSON } from "mongodb";
const text = d => BSON.EJSON.stringify(d, { relaxed: false });
const sorted = v => Array.isArray(v) ? v.map(sorted) : v && typeof v === "object" && !v._bsontype && !(v instanceof Date) ? Object.fromEntries(Object.keys(v).sort().map(k => [k, sorted(v[k])])) : v;
function at(doc, p) { const parts = p.split("."), last = parts.pop(); let d = doc; for (const k of parts) d = d[k] ??= {}; return [d, last]; }
export class Replica {
  constructor() { this.data = new Map(); this.count = 0; this.seen = new Set(); }
  apply(e) {
    this.count++; const t = e._id._data; if (this.seen.has(t)) return `event ${t} came twice`; this.seen.add(t);
    if (this.last && e.clusterTime.lessThan(this.last)) return "clusterTime went back"; this.last = e.clusterTime;
    if (!e.documentKey) return;
    const c = this.data.get(e.ns.coll) ?? this.data.set(e.ns.coll, new Map()).get(e.ns.coll), k = text(e.documentKey._id), had = c.get(k);
    if (e.operationType === "insert") { c.set(k, e.fullDocument); if (had) return `${e.ns.coll} ${k} inserted twice`; }
    else if (e.operationType === "replace") { c.set(k, e.fullDocument); if (!had) return `${e.ns.coll} ${k} replaced, never inserted`; }
    else if (e.operationType === "delete") { c.delete(k); if (!had) return `${e.ns.coll} ${k} deleted, never inserted`; }
    else if (e.operationType === "update") {
      if (!had) return `${e.ns.coll} ${k} updated, never inserted`;
      let wrong; if (e.fullDocumentBeforeChange && text(sorted(e.fullDocumentBeforeChange)) !== text(sorted(had))) wrong = `${e.ns.coll} ${k}: the pre-image ${text(e.fullDocumentBeforeChange)} is not ${text(had)}`;
      const u = e.updateDescription;
      for (const x of u.truncatedArrays ?? []) { const [d, l] = at(had, x.field); d[l].length = x.newSize; }
      for (const [p, v] of Object.entries(u.updatedFields ?? {})) { const [d, l] = at(had, p); d[l] = v; }
      for (const p of u.removedFields ?? []) { const [d, l] = at(had, p); delete d[l]; }
      return wrong;
    }
  }
  async compare(db) {
    const wrong = [];
    for (const { name, options } of await db.listCollections().toArray()) {
      if (name.startsWith("system.") || options.capped) continue;
      const c = new Map(this.data.get(name) ?? []); let n = 0;
      for await (const d of db.collection(name).find()) { const k = text(d._id), mine = c.get(k); c.delete(k); if (!mine) wrong.push(`${name} ${k} is missing in the copy`); else if (text(sorted(mine)) !== text(sorted(d))) wrong.push(`${name} ${k} differs: copy ${text(mine)}, database ${text(d)}`); n++; }
      if (c.size) wrong.push(`${name}: ${c.size} in the copy only, such as ${[...c.keys()][0]}`);
    }
    return wrong;
  }
}
