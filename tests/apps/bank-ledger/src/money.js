// Amounts are Decimal128 in the database and whole minor units (BigInt) in the program, never floating point.
import { Decimal128 } from "mongodb";
export const DIGITS = { INR: 2, USD: 2, EUR: 2, JPY: 0, KWD: 3 };
export function toMinor(value, currency) {
  const m = /^(-?)(\d+)(?:\.(\d+))?$/.exec(String(value)), d = DIGITS[currency];
  if (!m || d === undefined) throw new Error(`not an amount: ${value} ${currency}`);
  const part = (m[3] ?? "").replace(/0+$/, "");
  if (part.length > d) throw new Error(`too many digits: ${value} ${currency}`);
  return BigInt(m[1] + m[2] + part.padEnd(d, "0"));
}
export function toDecimal(minor, currency) {
  const d = DIGITS[currency], s = (minor < 0n ? -minor : minor).toString().padStart(d + 1, "0");
  return Decimal128.fromString((minor < 0n ? "-" : "") + (d ? `${s.slice(0, -d)}.${s.slice(-d)}` : s));
}
