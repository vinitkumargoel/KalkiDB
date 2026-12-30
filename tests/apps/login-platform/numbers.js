// The rounds of bench.sh as a table: the median round for each operation.   node numbers.js bench-results.jsonl
import { readFileSync } from 'node:fs';
const l = readFileSync(process.argv[2] ?? 'bench-results.jsonl', 'utf8').trim().split('\n').map(JSON.parse), mid = v => v.sort((a, b) => a - b)[v.length >> 1], ms = v => (v === undefined ? '' : v >= 100 ? Math.round(v).toLocaleString('en') : v.toPrecision(v < 10 ? 2 : 3)), per = v => (v >= 100 ? Math.round(v).toLocaleString('en') : v.toPrecision(3));
const get = (s, op, k) => { const v = l.filter(x => x.server === s && x.op === op).map(x => x[k]).filter(x => x !== undefined); return v.length ? mid(v) : undefined; };
console.log('| Operation | MongoDB a second | KalkiDB a second | KalkiDB is | Median ms, MongoDB | KalkiDB | 99th percentile ms, MongoDB | KalkiDB | Range over the rounds |\n| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |');
for (const op of new Set(l.filter(x => x.op).map(x => x.op))) {
  const m = get('mongodb', op, 'perSecond'), k = get('kalkidb', op, 'perSecond'), r = k / m, of = s => l.filter(x => x.server === s && x.op === op).map(x => x.perSecond), lo = Math.min(...of('kalkidb')) / Math.max(...of('mongodb')), hi = Math.max(...of('kalkidb')) / Math.min(...of('mongodb'));
  console.log(`| ${op} | ${per(m)} | ${per(k)} | ${r >= 1 ? `${r.toFixed(1 + (r < 2))} times as fast` : `${(1 / r).toFixed(2)} times slower`} | ${ms(get('mongodb', op, 'median'))} | ${ms(get('kalkidb', op, 'median'))} | ${ms(get('mongodb', op, 'p99'))} | ${ms(get('kalkidb', op, 'p99'))} | ${lo.toFixed(2)} to ${hi.toFixed(2)} |`);
}
console.log('\n| MB | MongoDB | KalkiDB |\n| --- | ---: | ---: |');
for (const w of ['after loading', 'at the end']) for (const [k, n] of [['memoryMB', 'own memory'], ['withFileCacheMB', 'with mapped files'], ['diskMB', 'disk']]) console.log(`| ${n}, ${w} | ${['mongodb', 'kalkidb'].map(s => mid(l.filter(x => x.server === s && x.size === w).map(x => x[k])).toLocaleString('en')).join(' | ')} |`);
