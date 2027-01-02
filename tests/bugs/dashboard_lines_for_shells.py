"""Names of files and buckets in the lines that the dashboard shows for a terminal stay one argument in each shell that is here. Runs the quoting of src/doors/web/ui.js with node.
The argument (the server program) is not used."""
import json
from lab import *
if not shutil.which("node"):
    skip("needs node")
f = os.path.join(os.path.dirname(os.path.abspath(__file__)), "../../src/doors/web/ui.js")
NAMES = ["plain", "two words", "a'b", "it's \\'; echo x", "x’; echo y", "a\\", "\\\\'", "“x” $HOME `id` \"q\"", "%PATH% $(id) & | ; <"]
js = """const [f, names] = process.argv.slice(1), l = require('fs').readFileSync(f, 'utf8').split('\\n').filter(x => /^const p?sh = /.test(x)).join('\\n');
const [sh, psh] = new Function(l + '\\nreturn [sh, psh]')();
console.log(JSON.stringify(JSON.parse(names).map(n => [sh(n), psh(n)])))"""
quoted = json.loads(subprocess.run(["node", "-e", js, f, json.dumps(NAMES)], capture_output=True, text=True, check=True).stdout)
bad = tried = 0
for shell in ("bash", "dash", "zsh", "fish", "pwsh"):
    if not shutil.which(shell):
        continue
    for name, (sh, psh) in zip(NAMES, quoted):
        print_it = f"[Console]::Out.Write({psh})" if shell == "pwsh" else "printf %s " + sh
        out = subprocess.run([shell, "-c", print_it], capture_output=True, text=True).stdout
        tried += 1
        if out != name:
            bad += 1
            print("BUG", shell, repr(name), "becomes", repr(out))
verdict(bad > 0, f"{bad} of {tried} names are taken for something else")
