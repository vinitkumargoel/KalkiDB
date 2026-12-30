// Where two answers differ, as a short list of paths.
export function diff(a, b, path = "", out = []) {
  if (out.length > 6) return out;
  if (a && b && typeof a == "object" && typeof b == "object" && Array.isArray(a) == Array.isArray(b)) {
    const ka = Object.keys(a), kb = Object.keys(b);
    if (ka.join("\0") != kb.join("\0")) { const x = ka.filter(k => !kb.includes(k)), y = kb.filter(k => !ka.includes(k)); out.push(x.length || y.length ? `${path}: only kalkidb ${x.slice(0, 5)} | only mongodb ${y.slice(0, 5)}` : `${path}: order ${ka.slice(0, 8)} | ${kb.slice(0, 8)}`); }
    for (const k of ka) if (k in b) diff(a[k], b[k], path + "/" + k, out);
  } else if (a !== b) out.push(`${path}: kalkidb ${JSON.stringify(a)?.slice(0, 160)} | mongodb ${JSON.stringify(b)?.slice(0, 160)}`);
  return out;
}
