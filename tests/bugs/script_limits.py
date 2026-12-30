"""What a script could do to the whole server: end it by going deep where nothing counted, work on past maxTimeMS, and take memory past every limit."""
from lab import *
s = Server("--memoryLimit", "512")
s.c.t.c.insert_one({"_id": 1})
went = []
def run(name, body, ms, most):
    pipe = [{"$project": {"r": {"$function": {"body": "function() {" + body + "}", "args": [], "lang": "js"}}}}]
    t = time.time()
    r = attempt(lambda: list(s.c.t.c.aggregate(pipe, maxTimeMS=ms)))
    print(f"{name}: {time.time() - t:.1f} s, {str(r)[:120]}")
    if time.time() - t > most:
        went.append(f"{name} took {time.time() - t:.0f} s")
    if not isinstance(attempt(s.c.admin.command, "ping"), dict):
        verdict(True, f"{name} ended the server", dead_ok=True)
deep = "const deep = (n, o) => { for (let i = 0; i < n; i++) o = [o]; return o };"
# each callback starts a new count of how deep it is, on the same stack
again = lambda what: deep + "let d = 0; const leaf = { toJSON() { if (++d > 5000) return 1; " + what + " } }; return JSON.stringify(deep(200, leaf)).length"
run("stringify in stringify", again("return JSON.stringify(deep(200, leaf)).length"), 10000, 15)
run("a comparison in stringify", again("return String(deep(190, { toString() { return JSON.stringify(deep(190, leaf)) } }))"), 10000, 15)
run("a pattern in the deep", again("if (d > 4000) return /((((((((((a*)*)*)*)*)*)*)*)*)*b/.test('aaaaaaaaaaaaaaaaaaaa'); return JSON.stringify(deep(200, leaf))"), 10000, 15)
run("a program in the deep", again("if (d > 4000) return eval('('.repeat(3000) + '1' + ')'.repeat(3000)); return JSON.stringify(deep(200, leaf))"), 10000, 15)
run("a deep answer", "let o = 1; for (let i = 0; i < 1e6; i++) o = [o]; return o", 10000, 15)
run("a deep answer from the deep", "const f = n => n ? f(n - 1) : (() => { let o = 1; for (let i = 0; i < 150; i++) o = [o]; return o })(); return f(3000)", 10000, 15)
run("sorts in sorts", "const f = n => [2, 1].sort((a, b) => n ? f(n - 1) : a - b); return f(1e6)", 10000, 15)
run("comparing long texts", "let s = 'x'.repeat(2e7), a = s + '1', b = s + '2'; a.charCodeAt(0); b.charCodeAt(0); let n = 0; for (;;) { if (a < b) n++ }", 2000, 6)
peak, stop = [0], [False]
def watch():
    while not stop[0]:
        peak[0] = max(peak[0], s.memory())
        time.sleep(.02)
th = threading.Thread(target=watch)
th.start()
run("bound arguments", "let base = Array(2e6).fill(7), k = []; for (let i = 0; i < 300; i++) k.push((() => 1).bind(null, ...base)); return k.length", 30000, 40)
stop[0] = True
th.join()
if peak[0] > 900:
    went.append(f"{peak[0]} MB under a limit of 512")
verdict(went, f"{went}, {peak[0]:.0f} MB at most")
