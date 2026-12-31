#!/usr/bin/env python3
"""Draws the charts of the README from docs/benchmarks.json, which has the numbers of docs/benchmarks.md.
They show the section "check": both servers measured on one machine on one day, so that no figure is an estimate. DocumentDB was not part of it.
usage: python3 tools/readme_chart.py     writes docs/images/benchmark-light.svg and benchmark-dark.svg"""
import json, os

NAMES = ("KalkiDB", "MongoDB")
with open(os.path.join(os.path.dirname(os.path.abspath(__file__)), "../docs/benchmarks.json")) as f:
    ROWS = {r["id"]: r for s in json.load(f)["sections"] for r in s["rows"]}
def values(row): return tuple(ROWS[row]["values"][n.lower()] for n in NAMES)
PANELS = [("Reads by id per second", "higher is better", values("check.read-by-id-64-connections"), "{:,}"),
          ("Inserts per second", "higher is better", values("check.insert"), "{:,}"),
          ("Own memory, 1M documents", "lower is better", values("check.own-memory-1m-documents-loaded"), "{} MB")]
THEMES = {"light": dict(ink="#191919", soft="#666666", ours="#257de0", other="#b8b8b8", line="#d9d9d9"),
          "dark": dict(ink="#efefef", soft="#9c9c9c", ours="#338ced", other="#5c5c5c", line="#3a3a3a")}
WIDTH, HEIGHT, LEFT, PANEL, STEP, BAR, LONGEST = 900, 138, 96, 268, 34, 18, 165

def bar(x, y, w, color):
    """Square at the baseline, round at the other end."""
    r = min(4, w / 2)
    return f'<path fill="{color}" d="M{x} {y}h{w - r:.1f}a{r:.1f} {r:.1f} 0 0 1 {r:.1f} {r:.1f}v{BAR - 2 * r:.1f}a{r:.1f} {r:.1f} 0 0 1 -{r:.1f} {r:.1f}h-{w - r:.1f}z"/>'

def draw(t):
    bold = ' font-weight="600"'  # no backslash inside {...} of an f-string before Python 3.12
    said = "; ".join(f"{title}: " + ", ".join(f"{n} {form.format(v)}" for n, v in zip(NAMES, vs)) for title, _, vs, form in PANELS)
    out = [f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {WIDTH} {HEIGHT}" width="{WIDTH}" height="{HEIGHT}" role="img" aria-label="{said}" '
           'font-family="-apple-system,BlinkMacSystemFont,Segoe UI,Helvetica,Arial,sans-serif" font-size="13">']
    for i, n in enumerate(NAMES):
        out.append(f'<text x="{LEFT - 10}" y="{65 + i * STEP + 14}" text-anchor="end" fill="{t["ink"]}"{bold if i == 0 else ""}>{n}</text>')
    for p, (title, better, values, form) in enumerate(PANELS):
        x = LEFT + p * PANEL
        out.append(f'<text x="{x}" y="22" font-size="14" font-weight="600" fill="{t["ink"]}">{title}</text><text x="{x}" y="41" font-size="12" fill="{t["soft"]}">{better}</text>')
        for i, v in enumerate(values):
            y, w = 65 + i * STEP, max(2, v / max(values) * LONGEST)
            out.append(bar(x, y, w, t["ours" if i == 0 else "other"]))
            out.append(f'<text x="{x + w + 7:.1f}" y="{y + 14}" fill="{t["ink"]}"{bold if i == 0 else ""}>{form.format(v)}</text>')
        out.append(f'<path stroke="{t["line"]}" d="M{x - .5} 57V{65 + (len(NAMES) - 1) * STEP + BAR + 8}"/>')
    return "\n".join(out) + "\n</svg>\n"

folder = os.path.join(os.path.dirname(os.path.abspath(__file__)), "../docs/images")
os.makedirs(folder, exist_ok=True)
for name, theme in THEMES.items():
    with open(f"{folder}/benchmark-{name}.svg", "w") as f: f.write(draw(theme))
