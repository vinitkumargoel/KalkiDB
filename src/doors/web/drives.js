"use strict";
// The tab "Drives" of the page "Server": over which drives stored files are spread, how each of them is, and how many more may fail. All of it comes with
// filesStatus (O.d, storage.js), and docs/drives.md says how it works.

SIGNS.drive = '<path d="M5.500 5h13L21 13v4.500a1.500 1.500 0 0 1-1.500 1.500h-15A1.500 1.500 0 0 1 3 17.500V13zM3 13h18M7 16v.01M10.500 16v.01"/>';
const DRIVES = {
  now: () => O.d?.drives,
  /** What it means that a drive is so, and what helps. */
  how: {
    good: ["ok", "Works", ""],
    faulty: ["bad", "Gives errors", "Files are read from it where it can, and nothing is written to it. It is tried again by itself. If this goes on, replace it."],
    gone: ["bad", "Can't be reached", "If it comes back, the server goes on with it by itself. If it doesn't, replace it."],
    empty: ["bad", "Is empty", "Most likely the disk is not mounted here. Mount it, and the server goes on by itself. If this is a new disk, choose Replace."],
    other: ["bad", "Is another drive", "What is there belongs to another server, or another server uses it. Put the right one back, or replace it."],
    newer: ["bad", "Belongs to a newer state", "It was used with another copy of the data folder since. Start the server with that one. Only if this one is right, trust the drives as they are."],
  },
  spares: d => d.spare === 1 ? "one may fail" : `${num(d.spare)} may fail`,
  /** One sentence on how files are, with its kind. */
  told(d) {
    const bad = d.list.filter(x => !x.leaves && x.state !== "good").length, failed = bad ? `${many(bad, "drive")} failed. ` : "";
    if (d.state === "lost") return ["bad", `<b>${failed}Some files can't be read until enough drives come back.</b> Nothing is deleted.`];
    if (d.state === "last") return ["bad", `<b>${failed}Every file is still readable, but if one more fails, files are lost.</b> ${DRIVES.help(d, bad)}`];
    if (d.state === "less") return ["warn", `<b>${failed}Every file is still readable, and ${d.mayFail === 1 ? "one more" : `${num(d.mayFail)} more`} may fail.</b> ${DRIVES.help(d, bad)}`];
    return ["ok", "All files are safe."];
  },
  help: (d, bad) => bad ? bad === 1 ? "Bring it back or replace it, below." : "Bring them back or replace them, below." : "The pieces that are missing are being made again.",
  /** A line for Health on the page Buckets. */
  check() {
    const d = DRIVES.now(), show = btn("drives", "Show drives", "link");
    if (!d) return ["Drives", "info", "Files are on one disk", "If it fails, only a backup or another member has them. The server can spread files over several drives, so that some may fail."];
    const [kind] = DRIVES.told(d), bad = d.list.filter(x => !x.leaves && x.state !== "good").length;
    return ["Drives", kind, bad ? `${many(bad, "drive")} failed` : d.state === "ok" ? `All ${num(d.list.filter(x => !x.leaves).length)} work, ${DRIVES.spares(d)}` : "Pieces are being made again", show];
  },
  /** A file as it lies on the drives: a field for each, and which of them are missing. */
  pieces(d) {
    const all = d.list.filter(x => !x.leaves), need = all.length - d.spare, gone = all.filter(x => x.state !== "good").length;
    return `<div class="dr-file"><div class="dr-cells" role="img" aria-label="${num(all.length - gone)} of ${num(all.length)} pieces are there, and ${num(need)} are enough">${all.map(x => `<span class="${x.state === "good" ? Number(x.lacks) ? "less" : "" : "gone"}">${num(x.drive)}</span>`).join("")}</div>
<p class="help">Each file lies in ${num(all.length)} pieces, one on each drive. <b>Any ${num(need)} of them are enough</b> to read it.</p></div>`;
  },
  one(x) {
    const [kind, word, help] = DRIVES.how[x.state] || ["warn", esc(x.state), ""], used = x.total ? 100 * (1 - Number(x.free) / Number(x.total)) : null, lacks = Number(x.lacks || 0), place = x.place || "";
    return `<article class="dr-one ${kind === "bad" && !x.leaves ? "ill" : ""}">${stPic("drive", x.leaves ? "" : kind)}<div class="dr-name"><h3>Drive ${num(x.drive)}</h3>${place ? `<span class="mono cut" title="${esc(place)}">${esc(plain(place))}</span>` : ""}</div>
<div class="dr-room">${used == null ? "" : `${meter(used)}<span class="help">${size(x.free)} free of ${size(x.total)}</span>`}</div>
<div class="dr-how st-how">${x.leaves ? state("info", "Being emptied") : state(kind, word)}</div>
<div class="dr-act">${x.leaves || x.state === "good" || !place ? "" : x.state === "newer" ? btn("drivetrust", "Trust the drives", "small") : btn("drivenew", "Replace", "small", x.id)}</div>
${x.leaves ? '<p class="help dr-more">What is on it is brought to the others. Then it goes from this list.</p>' : help ? `<p class="help dr-more">${help}${x.why ? ` The server says: ${esc(plain(x.why))}.` : ""}</p>` : lacks ? `<p class="help dr-more">${many(lacks, "piece")} to be made again here.</p>` : ""}</article>`;
  },
  body() {
    const d = DRIVES.now(), all = d.list.filter(x => !x.leaves), bad = all.filter(x => x.state !== "good").length, n = all.length, move = Number(d.toMove || 0), hurt = Number(d.toRepair || 0), [kind, text] = DRIVES.told(d), shared = all.filter(x => x.sharesDisk).length;
    return (d.on ? alert(text, kind) : alert("Files are being brought back to the data folder. Leave the drives in place until this list is gone.", "info"))
      + numberRow([["Drives", num(n), bad ? state("bad", `${num(bad)} failed`) : "all work"], d.on && ["May fail", d.mayFail == null ? "–" : num(d.mayFail), d.mayFail == null ? "too many have failed" : `of ${num(d.spare)} when all is well`],
        hurt ? ["To repair", num(hurt), "groups of files lack a piece"] : ["Repaired", num(d.repaired || 0), "pieces since the start"], move ? ["To move", num(move), "groups of files go to these drives"] : d.on && n > d.spare && ["Room for 100 GB", `${num(100 * n / (n - d.spare))} GB`, "with the spare pieces"]])
      + card(d.on ? `${many(n, "drive")}, ${DRIVES.spares(d)}` : "Drives", `${d.on && n > d.spare ? DRIVES.pieces(d) : ""}<div class="dr-all">${d.list.map(DRIVES.one).join("")}</div>`, { foot: shared ? state("warn", `${shared === n ? "All drives are" : `${num(shared)} drives are`} on a disk with another one. If that disk fails, they fail together.`) : "" });
  },
  tab: () => !O.d ? alert(O.wrong || explained({ code: 13 }), "info") : DRIVES.now() ? `<div id="drives" class="dr">${DRIVES.body()}</div>`
    : `<section class="st-none">${blank("drive", "Files are on one disk", "The server can cut each file into pieces and spread them over several drives. Then some of the drives may fail, and every file can still be read.", "", [["Mount the drives", "From 2 to 16, each with a disk of its own, and an empty folder on each.", ""], ["Start the server with them", "Files that are stored already move there in the background. Of 4 to 7 drives, two may fail.", "--filesOn /mnt/disk1/files,/mnt/disk2/files,/mnt/disk3/files,/mnt/disk4/files"]])}</section>`,
  tick: n => n % 3 ? [] : [may(pollStored())],
  show() { if (!DRIVES.now() !== !$("#drives")) draw(); else if (DRIVES.now()) put("drives", DRIVES.body()) },
};
Object.assign(ACT, {
  drives: () => { S.servertab = "drives"; if (where() === "server") draw(); else location.hash = "server" },
  drivenew: id => {
    const x = DRIVES.now().list.find(x => x.id === id);
    ask(`Replace drive ${num(x.drive)}`, `<label>Folder on the new drive<input name="place" value="${esc(x.place)}" autocomplete="off" spellcheck="false"></label><p class="help">It must be empty. If the new disk is mounted where the old one was, leave this as it is. The server makes again there what the old drive had, from the pieces on the others.</p>`, "Replace", async f => {
      await cmd("admin", { manageFileDrives: "replace", id, place: f.get("place").trim() }); await may(pollStored()); DRIVES.show(); say("Replaced. Its pieces are being made again.");
    });
  },
  drivetrust: () => ask("Trust the drives as they are", "<p>Files that were stored with the other copy of the data folder are not known here, and will be deleted from the drives. Do this only if that copy is not needed any more.</p>", "Trust the drives", async () => { await cmd("admin", { manageFileDrives: "trust" }); await may(pollStored()); DRIVES.show(); say("The server goes on with these drives.") }, "danger"),
});
