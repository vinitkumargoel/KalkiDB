// What of S3 is there, read from the tables of content/guide/s3-compatibility.md, which tools/check_s3.py compares with a running server.
import page from "../../content/guide/s3-compatibility.md?raw";
import docs from "../../../docs/files.md?raw";

export type State = "Works" | "Partly" | "Not there";
const plain = (text: string) => text.replace(/\[([^\]]+)\]\([^)]+\)/g, "$1").replaceAll("**", "");
export const groups = ["Files", "Buckets", "Signing, links and checksums", "What is not there"].map((title) => {
  const part = page.split(`\n## ${title}\n`)[1]?.split("\n## ")[0] ?? "";
  // | `Action` `Another` | **Works.** What one does. What else there is to say. |
  const rows = [...part.matchAll(/^\| ([^|]+) \| \*\*(Works|Partly|Not there)\.\*\* ([^.|]+)\. ?([^|]*) \|$/gm)].map((row) => ({
    name: row[3], state: row[2] as State, note: plain(row[4].trim()), actions: [...row[1].matchAll(/`([A-Z]\w+)`/g)].map((a) => a[1]),
  }));
  if (!rows.length || rows.length !== part.split("\n| ").length - 3) throw new Error(`s3-compatibility.md: the table under "${title}" is not where it was`);
  return { title, rows };
});
const all = groups.flatMap((g) => g.rows);
export const actions = (state: State) => all.filter((row) => row.state === state).reduce((n, row) => n + row.actions.length, 0);

/** Measured figures, from "What it costs" in docs/files.md. */
const cell = (name: string) => {
  const value = docs.split("\n## What it costs\n")[1]?.split("\n## ")[0].split("\n").find((line) => line.startsWith(`| ${name} |`))?.split("|")[2].trim().replace(" a second", "/s");
  if (!value) throw new Error(`docs/files.md: there is no figure for "${name}"`);
  return value;
};
export const costs = [
  { value: cell("Storing them, 8 at a time"), what: "files of 4 KB stored, 8 at a time" },
  { value: cell("Opening any one of them"), what: "to open any one of a million files" },
  { value: cell("The server's own memory with them, index included"), what: "of memory for a million files, index included" },
  { value: cell("A file of 200 MB, one connection, in"), what: "written, one file of 200 MB over one connection" },
];
