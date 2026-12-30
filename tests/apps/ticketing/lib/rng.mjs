// Random numbers that are the same for the same seed.
export class Rng {
  constructor(seed) { this.s = [...String(seed)].reduce((h, c) => Math.imul(h ^ c.charCodeAt(0), 16777619), 2166136261) >>> 0; }
  float() { let t = this.s = this.s + 0x6D2B79F5 | 0; t = Math.imul(t ^ t >>> 15, t | 1); t ^= t + Math.imul(t ^ t >>> 7, t | 61); return ((t ^ t >>> 14) >>> 0) / 4294967296; }
  int(n) { return Math.floor(this.float() * n); }
  pick(a) { return a[this.int(a.length)]; }
  chance(p) { return this.float() < p; }
}
