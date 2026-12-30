import { Set3 } from "./env.js";
const members = Number(process.argv[2] || 3);
await Promise.all([new Set3("kalkidb", 27100, members).start(), new Set3("mongodb", 27200, members).start()]); console.log("up"); process.exit(0);
