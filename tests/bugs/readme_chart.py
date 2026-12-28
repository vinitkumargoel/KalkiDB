"""tools/readme_chart.py is good Python for the versions before 3.12 too, where {...} of an f-string takes no backslash.

Looks at its text, as the Python that runs this may be a newer one. The argument (the server program) is not used."""
import io, os, sys, tokenize

src = open(os.path.join(os.path.dirname(os.path.abspath(__file__)), "../../tools/readme_chart.py"), encoding="utf8").read()
if not hasattr(tokenize, "FSTRING_START"):   # before 3.12, compiling says it
    try:
        compile(src, "readme_chart.py", "exec")
    except SyntaxError as e:
        print(e)
        sys.exit(1)
    sys.exit(0)
deep, bad = [], []
for t in tokenize.generate_tokens(io.StringIO(src).readline):
    if t.type == tokenize.FSTRING_START:
        deep.append(0)
    elif t.type == tokenize.FSTRING_END:
        deep.pop()
    elif deep and t.type == tokenize.OP and t.string in "{}":
        deep[-1] += 1 if t.string == "{" else -1
    elif deep and deep[-1] and "\\" in t.string:
        bad.append(t.start[0])
print("a backslash inside {...} on line", bad)
sys.exit(1 if bad else 0)
