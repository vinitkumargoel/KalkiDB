// The questions people ask before they try it, shown by Questions.astro and there for structured data too.
// Answers are plain text and begin with the answer. Every fact comes from docs/ and README.md.
// `page` is a page of the guide, and `link` the text of the link to it.
import { published } from "../site";

export const questions: { question: string; answer: string; page?: string; link?: string }[] = [
  {
    question: "What is KalkiDB?",
    answer: "KalkiDB is an AI-first database that is MongoDB-compatible and S3-compatible, with MCP and HTTP built in, in one server written in Rust. It speaks the protocols of MongoDB 9.0 and Amazon's S3, so drivers and libraries made for those talk to it. It is in beta.",
    page: "introduction",
    link: "What KalkiDB is",
  },
  {
    question: "Is KalkiDB a MongoDB alternative that works with my driver and Mongoose?",
    answer: "Yes, MongoDB's drivers, mongosh and Mongoose work with it, and an application usually only needs another address. In our tests 14,369 of 14,423 cases give the same answer as a real MongoDB 9.0.9. Atlas Search, Queryable Encryption and FIPS mode are not there.",
    page: "connect",
    link: "Connect your application",
  },
  {
    question: "Can AI agents such as Claude Code and Codex use KalkiDB?",
    answer: "Yes, Claude Code, Codex and Gemini CLI work with it over MCP, which the database serves itself once you start it with --auth --mcp 29017. Other agents that can send a key in a header should too; Grok Build (formerly Cursor) has the setting, but we haven't tried it. At first an agent only reads what you allow; you can hide fields, make changes wait for your approval, and see each change with the documents before and after. ChatGPT on the web can't connect yet, because it needs OAuth. Connectors on claude.ai need it too, except in organizations with the beta for request headers.",
    page: "ai-agents",
    link: "AI agents over MCP",
  },
  {
    question: "Does KalkiDB work with Cloudflare Workers, Vercel and AWS Amplify?",
    answer: "Yes, over its HTTP API, started with --auth --http 30017: it works from Cloudflare Workers, and from Node.js code on Vercel Functions or AWS Amplify because it only needs fetch, though nobody has tested it on those two. The server has to be reachable from there, through a domain or a tunnel, and the key stays on your server side, as requests from web pages are refused. The @kalkidb/http package is tested in Node.js, Deno, Bun and Cloudflare's runtime, but isn't on npm yet.",
    page: "http-api",
    link: "HTTP API for serverless functions",
  },
  {
    question: "Can KalkiDB take the place of MinIO or Amazon S3 in a self-hosted application?",
    answer: "It can, if your files fit on the disk of your server and you need no object lock, access lists or encryption with your own keys. It can't if files must outlive a data centre or need more disks than one machine holds. The S3-compatible storage is new, from the end of December 2026, so keep a copy of what you can't lose.",
    page: "files",
    link: "Self-hosted S3 storage: what works",
  },
  {
    question: "Does it work with the AWS SDKs, aws cli and rclone?",
    answer: "Yes, we test it with aws cli, boto3 (the AWS SDK for Python), the AWS SDK for JavaScript, rclone and s3cmd. We haven't tried the SDKs for other languages. Give them the server's address, a key you have made and the region us-east-1, and choose path-style addresses if asked. S3 is off until you start the server with --auth --s3 31017.",
    page: "files",
    link: "Set up keys and clients",
  },
  {
    question: "Why put files and the database in one server?",
    answer: "You run, watch and back up one program instead of two. A backup made with --backupTo holds documents and files, and restoring it brings both back to the same moment. What is known about each file is also a document that you can query.",
    page: "backups",
    link: "Back up documents and files",
  },
  {
    question: "Can I use KalkiDB in production?",
    answer: "Not yet: it is in beta, and nobody has run it in production. A single server is ready for a trial beside MongoDB, on data that you have a copy of.",
    page: "limits",
    link: "Limits and differences",
  },
  {
    question: "How do I move from MongoDB, and back again?",
    answer: "Copy a database with mongodump piped into mongorestore, and go back with the same two tools the other way round. Documents, indexes, collection options and views come along, but users don't. The content of files stored over S3 is not in a mongodump, so copy that with aws s3 sync.",
    page: "move-from-mongodb",
    link: "Move from MongoDB, step by step",
  },
  {
    question: "How much memory does it need?",
    answer: "Little: with a million documents loaded it used 12 MB of its own memory in our benchmark, where MongoDB used 598 MB. That leaves out the system's file cache, and indexes must fit in memory, so the need grows with them. In Docker, give the server 512 MB or more.",
    page: "performance",
    link: "Speed and memory",
  },
  {
    question: "Does KalkiDB run in Docker, on Windows and on macOS?",
    answer: "Yes, in Docker and on Linux; Windows and macOS builds are experimental. The Docker image is for x86-64, and Linux builds are for x86-64 and 64-bit ARM. The Windows and macOS builds have never run on a real Windows or Mac, so use Docker there, or WSL on Windows.",
    page: "install",
    link: "Install KalkiDB",
  },
  {
    question: "What does KalkiDB cost, and under which licence?",
    answer: `It costs nothing and is licensed under Apache 2.0.${published ? "" : " The repository, downloads and Docker image are not public yet."}`,
  },
];
