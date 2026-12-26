// The half of the shell that waits: sockets and child processes, in a thread of its own, so that the shell can block on it.
import {workerData} from "node:worker_threads";
import net from "node:net";
import {spawn} from "node:child_process";
import fs from "node:fs";

const {port, flag} = workerData, sockets = new Map(), children = new Map(); let next = 1, output = "";
const done = (r) => { port.postMessage(r); Atomics.store(flag, 0, 1); Atomics.notify(flag, 0); };
const failed = (e) => done({error: e.code == "ENOTFOUND" || e.code == "EAI_AGAIN" ? "host" : "network", message: e.message || e.code});

const ops = {
    open({host, port, path, timeout}) {
        const s = path ? net.connect(path) : net.connect({host, port, noDelay: true}), c = {s, parts: [], size: 0, want: null, dead: null}, id = next++;
        const t = setTimeout(() => s.destroy(new Error("connect timed out")), timeout);
        s.once("connect", () => { clearTimeout(t); sockets.set(id, c); done({id}); });
        s.on("data", (d) => { c.parts.push(d); c.size += d.length; answer(c); });
        const end = (e) => { clearTimeout(t); if (!sockets.has(id)) { if (!c.dead) { c.dead = e; failed(e); } return; } c.dead ??= e; if (c.want) { c.want = null; failed(c.dead); } };
        s.on("error", end); s.on("close", () => end(new Error("Connection closed by peer")));
    },
    send({id, data, reply}) {
        const c = sockets.get(id); if (!c || c.dead) return failed(c?.dead ?? new Error("closed"));
        c.s.write(data); if (!reply) return done({}); c.want = true; answer(c);
    },
    more({id}) { const c = sockets.get(id); if (!c || c.dead) return failed(c?.dead ?? new Error("closed")); c.want = true; answer(c); },
    close({id}) { sockets.get(id)?.s.destroy(); sockets.delete(id); done({}); },
    start({cmd, args, env, tag, quiet}) {
        const p = spawn(cmd, args, {env, stdio: ["ignore", "pipe", "pipe"]}), c = {p, code: null, waiting: []};
        p.on("error", (e) => { if (p.pid) return; done({error: "spawn", message: e.message}); });
        if (!p.pid) return;
        children.set(p.pid, c);
        for (const s of [p.stdout, p.stderr]) {
            let rest = ""; s.setEncoding("utf8");
            const line = (l) => { output += `${tag}${p.pid}| ${l}\n`; if (output.length > 1 << 26) output = output.slice(-(1 << 25)); if (!quiet) fs.writeSync(1, `${tag}${p.pid}| ${l}\n`); };
            s.on("data", (d) => { const l = (rest + d).split("\n"); rest = l.pop(); l.forEach(line); }); s.on("end", () => rest && line(rest));
        }
        p.on("close", (code, signal) => { c.code = code ?? -signals[signal] ?? -1; c.waiting.forEach((f) => f(c.code)); });
        done({pid: p.pid});
    },
    wait({pid}) { const c = children.get(pid); if (!c) return done({code: 0}); if (c.code !== null) done({code: c.code}); else c.waiting.push((code) => done({code})); },
    check({pid}) { const c = children.get(pid); setTimeout(() => done(c && c.code === null ? {alive: true} : {alive: false, code: c?.code ?? 0}), 5); },
    kill({pid, signal}) { try { process.kill(pid, signal); } catch { /* gone already */ } done({}); },
    running() { done({pids: [...children].filter(([, c]) => c.code === null).map(([pid]) => pid)}); },
    output() { setTimeout(() => done({text: output}), 20); },
    clear() { output = ""; done({}); },
};
const signals = {SIGHUP: 1, SIGINT: 2, SIGQUIT: 3, SIGABRT: 6, SIGKILL: 9, SIGSEGV: 11, SIGTERM: 15};
function answer(c) {
    if (!c.want || c.size < 4) return;
    if (c.parts[0].length < 4) c.parts = [Buffer.concat(c.parts)];
    const n = c.parts[0].readInt32LE(0); if (c.size < n) return;
    const all = c.parts.length > 1 ? Buffer.concat(c.parts) : c.parts[0], rest = all.subarray(n);
    c.parts = rest.length ? [rest] : []; c.size = rest.length; c.want = null; done({data: all.subarray(0, n)});
}
port.on("message", (m) => { try { ops[m.op](m); } catch (e) { done({error: "internal", message: e.stack}); } });
