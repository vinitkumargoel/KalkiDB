// A made-up risk to insure.
import { dec } from "./lib.js";
import { COVERS, PRODUCTS, REGIONS } from "./app.js";
export function risk(r) { const v = () => dec(r.of([r.int(1000, 9999), `${r.int(1e4, 9e4)}.${r.int(10, 99)}`, `${r.int(100, 900)}E+3`, `${r.int(1, 9)}00000.00`])); return { product: r.of(PRODUCTS), region: r.of(REGIONS), age: r.int(17, 99), sum: v(), covers: r.some(COVERS, r.int(1, 4)).map((code) => ({ code, limit: dec(r.of(["5000", "25000.00", "1E+5", "2500000"])), ded: dec(r.of(["0", "150", "500.00", "1000"])) })), ...(r.is(0.6) ? { objects: Array.from({ length: r.int(1, 4) }, (_, i) => ({ id: i, value: r.of([dec(r.int(1, 99999) + ".5"), r.int(1, 99999), r.int(1, 99999) + 0.25]) })) } : {}) }; }
