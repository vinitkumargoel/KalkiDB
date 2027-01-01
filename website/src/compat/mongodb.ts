// What of MongoDB is there, read from docs/compatibility.md at the build, so that the page can't say anything else than the tests found.
import table from "../../../docs/compatibility.md?raw";
import limits from "../../../docs/limits.md?raw";

const number = (text: string) => Number(text.replace(/[*,\s]/g, ""));
const plain = (text: string) => text.replace(/\[([^\]]+)\]\([^)]+\)/g, "$1");
const fail = (what: string): never => { throw new Error(`docs/compatibility.md changed: ${what}. Look at what /mongodb-compatibility says about it`); };

const counts = [...table.matchAll(/^\| (.+?) \| (\S+) \| (\S+) \| (\S+) \| ([\d,*]+) of ([\d,*]+) \|$/gm)].map((row) => ({
  area: row[1].replaceAll("*", ""), works: number(row[2]), partly: number(row[3]), missing: number(row[4]), passed: number(row[5]), cases: number(row[6]),
}));
export const total = counts.pop()!;
if (total?.area !== "Total" || total.missing) fail("its table of areas");
export const features = total.works + total.partly;

export const tested = /MongoDB (\d+\.\d+\.\d+), and the full answers/.exec(table)?.[1] ?? fail("the version of MongoDB");
export const day = /same answer \((\d+ \w+ \d{4}), commit/.exec(table)?.[1] ?? fail("the day of the comparison");
if (!table.includes("Three can change which documents a query finds, all of them only when `hint` forces an index")) fail("what the differences do");

/** What differs, by the name of the feature. The text may have `code` in it. */
export const differences = [...table.split("## What is only partly there")[1].split("\n### ")[0].matchAll(/^\| (.+?) \| (.+) \|$/gm)]
  .slice(1).filter((row) => !row[1].startsWith("---")).map((row) => ({ name: row[1].replaceAll("`", ""), text: plain(row[2]) }));
const differs = new Map(differences.map((d) => [d.name, d.text]));

// The lists under "Every feature". Names with a comma in them are put together again.
const JOINED = ["$$KEEP, $$DESCEND, $$PRUNE", "Collation: caseLevel, caseFirst", "Collation: alternate, maxVariable, backwards"];
const lists = new Map([...table.matchAll(/<summary><b>(.+?)<\/b> \((\d+)\)<\/summary>\s+(.+)\n/g)].map((list) => {
  let text = list[3].replaceAll("`", "");
  for (const name of JOINED) text = text.replace(name, name.replaceAll(", ", "\0"));
  const names = text.split(", ").map((name) => name.replaceAll("\0", ", "));
  if (names.length !== Number(list[2])) fail(`${list[1]} has ${names.length} names, not ${list[2]}`);
  return [list[1], names] as const;
}));

// The areas under names that say what one does with them.
const NAMES: Record<string, string> = {
  "Reading and writing": "Read and write documents",
  "Other commands": "Manage the server, collections and indexes",
  "Query and projection operators": "Query and projection operators",
  "Update operators": "Update operators",
  "Aggregation stages": "Aggregation stages",
  "Accumulators": "Accumulators for $group",
  "Window functions": "Window functions for $setWindowFields",
  "Expression operators": "Expression operators",
  "Aggregation variables": "Aggregation variables",
  "Index types and options": "Index types and options",
  "Collection types, validation and collation": "Collection types, validation and collation",
  "BSON types": "BSON types",
  "Users and security": "Users, roles and sign-in",
  "Large features and tools": "Transactions, change streams, replication and tools",
};
const MOVING = "Moving an application (what breaks in practice)";
/** Whole applications are run too: three checks without names of their own. */
export const moving = counts.find((row) => row.area === MOVING) ?? fail(MOVING);
export const areas = counts.filter((row) => row.area !== MOVING).map((row) => {
  const names = [...(lists.get(row.area) ?? fail(`there is no list for ${row.area}`))];
  // (it is compared, but stands only among what differs)
  if (row.area === "Large features and tools" && !names.includes("Sharding")) names.push("Sharding");
  const all = names.map((name) => ({ name, differs: differs.get(name) }));
  if (all.length !== row.works + row.partly || all.filter((f) => f.differs).length !== row.partly) fail(`the features of ${row.area} don't fit its counts`);
  return { ...row, title: NAMES[row.area] ?? fail(`the area ${row.area} is new`), features: all };
});

/** What the comparison leaves out, because it isn't there. After docs/limits.md and the end of "Small things" in docs/compatibility.md. */
export const missing = [
  { name: "Queryable Encryption", also: "createEncryptedCollection compactStructuredEncryptionData encrypted", text: "`createEncryptedCollection` is refused. Client-side field level encryption works: the driver does it." },
  { name: "An index behind `$search`", also: "Atlas Search $searchMeta $vectorSearch vector embeddings", text: "The stage works, with Atlas's commands, but each query reads the whole collection, so its time grows with it. `$vectorSearch` has an index, but not for searches with a filter. They are not part of the comparison." },
  { name: "FIPS mode", also: "", text: "It won't be added." },
  { name: "Members from MongoDB", also: "replica set cluster mixed", text: "A MongoDB server can't be a member of a KalkiDB replica set or cluster, nor the other way round." },
];
if (!limits.includes("createEncryptedCollection") || !limits.includes("**Won't be added:** FIPS mode")) fail("docs/limits.md, on what is missing");

export const count = (value: number) => value.toLocaleString("en-US");
/** Text between backticks is code. */
export const pieces = (text: string) => text.split("`").map((text, i) => ({ text, code: i % 2 === 1 }));
