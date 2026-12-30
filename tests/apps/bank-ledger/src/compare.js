// Documents as text that shows types, the order of fields, and every digit of a decimal.
import { EJSON } from "bson";
// MongoDB puts this before some errors of an update, KalkiDB does not. Only words: they are counted once, in the report, and left out here
const PREFIX = /^Plan executor error during \w+ :: caused by :: /;
export const text = (x) => EJSON.stringify(x ?? null, { relaxed: false });
/** An error without what differs from run to run. */
export function errorOf(e) {
  const r = e.errorResponse ?? {};
  return { error: e.code ?? e.name, name: r.codeName ?? e.codeName, message: String(r.errmsg ?? e.message).replace(PREFIX, "").replace(/^Caused by :: .*? :: (?=Please retry)/, "").replace(/(txnNumber|txnRetryCounter)[^,}]*/g, "$1").replace(/[0-9a-f]{8}-[0-9a-f-]{27}/g, "<uuid>").replace(/cursor \d+/g, "cursor <id>").replace(/session .*/, "").replace(/Timestamp\(\d+, \d+\)/g, "<ts>"), ...(e.errorLabels?.length && { labels: [...e.errorLabels].sort() }), ...(r.keyPattern && { keyPattern: r.keyPattern, keyValue: r.keyValue }), ...(r.errInfo && { errInfo: r.errInfo }) };
}
export const attempt = async (work) => { try { return await work(); } catch (e) { return errorOf(e); } };
export class Differences {
  constructor(limit = 25) { this.same = 0; this.list = []; this.limit = limit; }
  check(what, ours, theirs) {
    const a = text(ours), b = text(theirs);
    if (a === b) { this.same++; return true; }
    this.list.push({ what, kalkidb: a, mongodb: b });
    if (this.list.length <= this.limit) {
      let i = 0; while (a[i] === b[i]) i++;
      const from = Math.max(0, i - 150);
      console.log(`DIFFERENT ${what}\n  KalkiDB: ${from ? "..." : ""}${a.slice(from, i + 350)}\n  MongoDB: ${from ? "..." : ""}${b.slice(from, i + 350)}`);
    }
    return false;
  }
}
