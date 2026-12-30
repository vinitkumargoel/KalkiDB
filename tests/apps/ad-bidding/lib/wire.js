// A connection without a driver, for commands that carry a session, transaction and statement numbers of our own.
import net from "node:net";
import { BSON } from "mongodb";
export class Wire {
  static async open(port) { const w = new Wire(); w.waiting = []; w.buffer = Buffer.alloc(0); w.id = 1; w.socket = net.connect(port, "127.0.0.1"); w.socket.setNoDelay(true); w.socket.on("error", () => {});
    w.socket.on("data", (d) => { w.buffer = Buffer.concat([w.buffer, d]); while (w.buffer.length >= 4 && w.buffer.length >= w.buffer.readInt32LE(0)) { const n = w.buffer.readInt32LE(0), body = w.buffer.subarray(21, n); w.buffer = w.buffer.subarray(n); w.waiting.shift().resolve(BSON.deserialize(body, { promoteLongs: false })); } });
    w.socket.on("close", () => { for (const x of w.waiting) x.reject(new Error("connection closed")); w.waiting = []; });
    await new Promise((resolve, reject) => { w.socket.once("connect", resolve); w.socket.once("error", reject); }); return w; }
  /** The whole reply, also when it is an error. */
  command(db, cmd) {
    const body = BSON.serialize({ ...cmd, $db: db }, { ignoreUndefined: true }), head = Buffer.alloc(21);
    head.writeInt32LE(21 + body.length, 0); head.writeInt32LE(this.id++, 4); head.writeInt32LE(2013, 12);
    return new Promise((resolve, reject) => { this.waiting.push({ resolve, reject }); this.socket.write(Buffer.concat([head, body])); });
  }
  close() { this.socket.destroy(); }
}
